//! Cliente TLS 1.3 sin E/S (RFC 8446): recibe bytes del servidor, deja en una cola los que hay que
//! enviar y entrega el texto claro. [`crate::TlsStream`] lo une a un transporte.
//!
//! Solo TLS 1.3, con (EC)DHE completo: sin 0-RTT y, de momento, sin reanudacion (los tickets se
//! leen y se descartan). Lo ofrecido se relee del ClientHello enviado y todo lo que contesta el
//! servidor se contrasta con ello: versiones, suite, grupo, firma, ALPN y cada extension.
//!
//! Limites frente a un servidor hostil: un mensaje de handshake de como mucho [`MAX_MESSAGE`],
//! [`MAX_HANDSHAKE`] en total, [`MAX_CHAIN`] certificados, un solo HelloRetryRequest (con una
//! `cookie` de como mucho [`MAX_COOKIE`]) y un solo CCS, [`MAX_EMPTY_RECORDS`] registros vacios
//! seguidos y [`MAX_NOISE`] mensajes de despues del handshake (tickets, KeyUpdate) sin datos de
//! aplicacion por medio. Un `close_notify` en el handshake es un corte, y despues de el no se
//! guarda nada mas de lo recibido.

use std::sync::Arc;

use crate::codec::{Reader, extensions, put_vec};
use crate::error::{Alert, CertError, Error};
use crate::hello::{self, EXT_ALPN, EXT_COOKIE, EXT_KEY_SHARE, EXT_SUPPORTED_VERSIONS, HelloParams, NamedGroup, Negotiated, Offer, ServerHello};
use crate::record::{self, Deframer, MAX_PLAINTEXT, Protection, RawRecord};
use crate::schedule::{self, CipherSuite, HandshakeSecrets, Secret, Transcript};
use crate::verify::{CertVerifier, VerifiedChain};
use rsm_crypto::prim::{self, AeadAlg, EcCurve, EcdhKey, HashKind, PublicKey, SigAlg, X25519Key};
use rsm_crypto::x509::Certificate;

/// Mayor mensaje de handshake (un Certificate con una cadena larga cabe de sobra).
pub const MAX_MESSAGE: usize = 128 * 1024;
/// Mayor suma de mensajes de handshake recibidos hasta el Finished del servidor.
pub const MAX_HANDSHAKE: usize = 256 * 1024;
/// Mayor numero de certificados en la cadena del servidor.
pub const MAX_CHAIN: usize = 16;
/// Mayor `cookie` de un HelloRetryRequest que se devuelve (el ClientHello que lo lleva se trocea
/// en registros de 2^14 en cualquier caso).
pub const MAX_COOKIE: usize = 16 * 1024;
/// Registros vacios seguidos que se toleran.
pub const MAX_EMPTY_RECORDS: u32 = 32;
/// Mensajes de despues del handshake seguidos sin datos de aplicacion.
pub const MAX_NOISE: u32 = 32;
/// Registros cifrados con una clave antes de renovarla (por debajo del limite de AES-GCM).
pub const KEY_UPDATE_AFTER: u64 = 1 << 24;

const HS_ENCRYPTED_EXTENSIONS: u8 = 8;
const HS_CERTIFICATE: u8 = 11;
const HS_CERTIFICATE_REQUEST: u8 = 13;
const HS_CERTIFICATE_VERIFY: u8 = 15;
const HS_FINISHED: u8 = 20;
const HS_NEW_SESSION_TICKET: u8 = 4;
const HS_KEY_UPDATE: u8 = 24;

/// Configuracion del cliente, compartida entre conexiones.
#[derive(Clone)]
pub struct ClientConfig {
    /// Protocolos ALPN en orden de preferencia (vacio: sin ALPN).
    pub alpn: Vec<Vec<u8>>,
    pub verifier: Arc<dyn CertVerifier>,
    /// Suites en orden de preferencia (las tres de TLS 1.3 por defecto).
    pub cipher_suites: Vec<CipherSuite>,
    /// Grupos en orden de preferencia; se envia `key_share` del primero.
    pub groups: Vec<NamedGroup>,
    /// Modo de compatibilidad con cajas intermedias (RFC 8446, D.4): `legacy_session_id` de 32
    /// bytes y un CCS antes del segundo vuelo, como Chrome.
    pub compat_mode: bool,
    /// Segundos Unix para el verificador (`None`: el reloj del sistema).
    pub now: Option<i64>,
}

impl ClientConfig {
    pub fn new(verifier: Arc<dyn CertVerifier>) -> ClientConfig {
        ClientConfig {
            alpn: Vec::new(),
            verifier,
            cipher_suites: vec![CipherSuite::AES_128_GCM_SHA256, CipherSuite::AES_256_GCM_SHA384, CipherSuite::CHACHA20_POLY1305_SHA256],
            groups: vec![NamedGroup::X25519, NamedGroup::SECP256R1, NamedGroup::SECP384R1],
            compat_mode: true,
            now: None,
        }
    }
}

/// Datos de una conexion establecida.
#[derive(Clone, Debug)]
pub struct ConnectionInfo {
    pub cipher_suite: CipherSuite,
    pub group: NamedGroup,
    /// Esquema del CertificateVerify del servidor.
    pub signature_scheme: u16,
    pub alpn: Option<Vec<u8>>,
    /// Cadena que envio el servidor, la hoja primero.
    pub peer_chain: Vec<Vec<u8>>,
    /// Lo que devolvio el verificador.
    pub verified: VerifiedChain,
}

/// Clave efimera propia de un `key_share`.
enum Share {
    X25519(X25519Key),
    Ec(EcdhKey),
}

impl Share {
    fn public(&self) -> Vec<u8> {
        match self {
            Share::X25519(k) => k.public().to_vec(),
            Share::Ec(k) => k.public(),
        }
    }

    fn agree(&self, peer: &[u8]) -> Option<Secret> {
        match self {
            Share::X25519(k) => {
                let mut s = k.agree(peer.try_into().ok()?)?;
                let v = s.to_vec();
                // La copia temporal en la pila tampoco se deja.
                rsm_crypto::wipe(&mut s);
                Some(Secret(v))
            }
            Share::Ec(k) => k.agree(peer).map(Secret),
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum State {
    ServerHello,
    EncryptedExtensions,
    CertificateOrRequest,
    Certificate,
    CertificateVerify,
    Finished,
    Connected,
    Failed,
}

/// Lo que las pruebas inyectan para reproducir trazas (RFC 8448): ClientHello exactos y claves
/// efimeras conocidas.
#[cfg(test)]
#[derive(Default)]
pub(crate) struct TestHooks {
    pub hellos: std::collections::VecDeque<Vec<u8>>,
    pub x25519: std::collections::VecDeque<[u8; 32]>,
    pub ec: std::collections::VecDeque<Vec<u8>>,
}

/// Conexion TLS 1.3 de cliente.
pub struct Client {
    config: Arc<ClientConfig>,
    server_name: String,
    sni: Option<String>,
    state: State,
    deframer: Deframer,
    out: Vec<u8>,
    transcript: Transcript,
    offer: Offer,
    shares: Vec<(u16, Share)>,
    retried: bool,
    retry_suite: Option<u16>,
    retry_group: Option<u16>,
    suite: CipherSuite,
    aead: AeadAlg,
    hash: HashKind,
    group: NamedGroup,
    secrets: Option<HandshakeSecrets>,
    read: Option<Protection>,
    write: Option<Protection>,
    read_traffic: Option<Secret>,
    write_traffic: Option<Secret>,
    hs_buf: Vec<u8>,
    hs_total: usize,
    cert_requested: bool,
    peer_chain: Vec<Vec<u8>>,
    verified: Option<VerifiedChain>,
    signature_scheme: u16,
    alpn: Option<Vec<u8>>,
    send_limit: usize,
    ccs_seen: bool,
    ccs_sent: bool,
    empty_records: u32,
    noise: u32,
    plain: Vec<u8>,
    plain_pos: usize,
    peer_closed: bool,
    sent_close: bool,
    #[cfg(test)]
    hooks: TestHooks,
}

/// Nombre que se envia en SNI: ninguno para IP literales; minusculas y sin el punto final.
fn sni_of(server_name: &str) -> Result<Option<String>, Error> {
    let name = server_name.strip_suffix('.').unwrap_or(server_name);
    if name.is_empty() || name.len() > 253 || !name.bytes().all(|b| b.is_ascii_graphic()) {
        return Err(Error::proto(Alert::INTERNAL_ERROR, "invalid server name"));
    }
    if name.parse::<std::net::IpAddr>().is_ok() {
        return Ok(None);
    }
    Ok(Some(name.to_ascii_lowercase()))
}

fn random32() -> Result<[u8; 32], Error> {
    let mut b = [0u8; 32];
    prim::random(&mut b).map_err(|_| Error::Crypto)?;
    Ok(b)
}

impl Client {
    /// Empieza una conexion con `server_name` (nombre ASCII en forma A o IP literal sin corchetes):
    /// deja el ClientHello en la cola de salida.
    pub fn new(config: Arc<ClientConfig>, server_name: &str) -> Result<Client, Error> {
        Client::start(
            config,
            server_name,
            #[cfg(test)]
            TestHooks::default(),
        )
    }

    #[cfg(test)]
    pub(crate) fn with_hooks(config: Arc<ClientConfig>, server_name: &str, hooks: TestHooks) -> Result<Client, Error> {
        Client::start(config, server_name, hooks)
    }

    fn start(config: Arc<ClientConfig>, server_name: &str, #[cfg(test)] hooks: TestHooks) -> Result<Client, Error> {
        let sni = sni_of(server_name)?;
        let mut c = Client {
            config,
            server_name: server_name.to_owned(),
            sni,
            state: State::ServerHello,
            deframer: Deframer::default(),
            out: Vec::new(),
            transcript: Transcript::new(),
            offer: Offer::default(),
            shares: Vec::new(),
            retried: false,
            retry_suite: None,
            retry_group: None,
            suite: CipherSuite(0),
            aead: AeadAlg::Aes128Gcm,
            hash: HashKind::Sha256,
            group: NamedGroup(0),
            secrets: None,
            read: None,
            write: None,
            read_traffic: None,
            write_traffic: None,
            hs_buf: Vec::new(),
            hs_total: 0,
            cert_requested: false,
            peer_chain: Vec::new(),
            verified: None,
            signature_scheme: 0,
            alpn: None,
            send_limit: MAX_PLAINTEXT,
            ccs_seen: false,
            ccs_sent: false,
            empty_records: 0,
            noise: 0,
            plain: Vec::new(),
            plain_pos: 0,
            peer_closed: false,
            sent_close: false,
            #[cfg(test)]
            hooks,
        };
        let first = *c.config.groups.first().ok_or(Error::proto(Alert::INTERNAL_ERROR, "no groups configured"))?;
        let share = c.new_share(first)?;
        c.shares.push((first.0, share));
        let random = random32()?;
        let session_id = if c.config.compat_mode { random32()?.to_vec() } else { Vec::new() };
        c.send_hello(random, &session_id, None, 1)?;
        Ok(c)
    }

    fn new_share(&mut self, g: NamedGroup) -> Result<Share, Error> {
        #[cfg(test)]
        {
            if g == NamedGroup::X25519
                && let Some(s) = self.hooks.x25519.pop_front()
            {
                return Ok(Share::X25519(X25519Key::from_secret(s)));
            }
            let curve = if g == NamedGroup::SECP256R1 {
                Some(EcCurve::P256)
            } else if g == NamedGroup::SECP384R1 {
                Some(EcCurve::P384)
            } else {
                None
            };
            if let Some(c) = curve
                && let Some(d) = self.hooks.ec.pop_front()
            {
                return EcdhKey::from_private(c, &d).map(Share::Ec).ok_or(Error::Crypto);
            }
        }
        match g {
            NamedGroup::X25519 => X25519Key::generate().map(Share::X25519).map_err(|_| Error::Crypto),
            NamedGroup::SECP256R1 => EcdhKey::generate(EcCurve::P256).map(Share::Ec).map_err(|_| Error::Crypto),
            NamedGroup::SECP384R1 => EcdhKey::generate(EcCurve::P384).map(Share::Ec).map_err(|_| Error::Crypto),
            _ => Err(Error::proto(Alert::INTERNAL_ERROR, "unsupported group configured")),
        }
    }

    /// Escribe, envia y anota en el transcript un ClientHello.
    fn send_hello(&mut self, random: [u8; 32], session_id: &[u8], cookie: Option<&[u8]>, record_minor: u8) -> Result<(), Error> {
        let suites: Vec<u16> = self.config.cipher_suites.iter().map(|s| s.0).collect();
        let groups: Vec<u16> = self.config.groups.iter().map(|g| g.0).collect();
        let shares: Vec<(u16, Vec<u8>)> = self.shares.iter().map(|(g, s)| (*g, s.public())).collect();
        let msg = hello::client_hello(&HelloParams {
            random,
            session_id,
            server_name: self.sni.as_deref(),
            alpn: &self.config.alpn,
            suites: &suites,
            groups: &groups,
            shares: &shares,
            cookie,
        });
        #[cfg(test)]
        let msg = self.hooks.hellos.pop_front().unwrap_or(msg);
        let offer = Offer::parse(&msg).ok_or(Error::proto(Alert::INTERNAL_ERROR, "own ClientHello unreadable"))?;
        // Cada clave propia tiene que ir en el ClientHello (lo comprueba tambien con los inyectados).
        if !shares.iter().all(|s| offer.shares.contains(s)) {
            return Err(Error::proto(Alert::INTERNAL_ERROR, "key share missing from ClientHello"));
        }
        self.offer = offer;
        self.transcript.add(&msg);
        record::plaintext(record::HANDSHAKE, record_minor, &msg, &mut self.out);
        Ok(())
    }

    /// Bytes que hay que enviar al servidor (se vacia la cola).
    pub fn take_output(&mut self) -> Vec<u8> {
        std::mem::take(&mut self.out)
    }

    pub fn has_output(&self) -> bool {
        !self.out.is_empty()
    }

    pub fn is_handshaking(&self) -> bool {
        !matches!(self.state, State::Connected | State::Failed)
    }

    /// Hay que leer del transporte: no queda texto claro y falta para un registro completo.
    pub fn wants_read(&self) -> bool {
        self.plain_pos >= self.plain.len() && !self.peer_closed && self.state != State::Failed && self.deframer.wants_more()
    }

    /// Conectado y sin nada a medias: ni un registro ni un mensaje de handshake partido.
    pub fn at_record_boundary(&self) -> bool {
        self.state == State::Connected && self.deframer.is_empty() && self.hs_buf.is_empty()
    }

    /// Bytes recibidos aun sin trocear en registros.
    #[cfg(test)]
    pub(crate) fn buffered(&self) -> usize {
        self.deframer.buffered()
    }

    /// El servidor envio `close_notify`: no llegaran mas datos.
    pub fn peer_closed(&self) -> bool {
        self.peer_closed
    }

    pub fn info(&self) -> Option<ConnectionInfo> {
        if self.state != State::Connected {
            return None;
        }
        Some(ConnectionInfo {
            cipher_suite: self.suite,
            group: self.group,
            signature_scheme: self.signature_scheme,
            alpn: self.alpn.clone(),
            peer_chain: self.peer_chain.clone(),
            verified: self.verified.clone().unwrap_or_default(),
        })
    }

    /// Entrega bytes recibidos del servidor y procesa los registros completos. Tras un error se
    /// deja en la cola la alerta para el servidor y la conexion ya no sirve.
    pub fn receive(&mut self, data: &[u8]) -> Result<(), Error> {
        if self.state == State::Failed {
            return Err(Error::proto(Alert::INTERNAL_ERROR, "connection already failed"));
        }
        // Tras el `close_notify` no se guarda nada mas (ni se lee: no hay limite que lo acote).
        if self.peer_closed {
            let e = Error::unexpected("data after close_notify");
            self.fail(&e);
            return Err(e);
        }
        self.deframer.push(data);
        let r = self.process();
        if let Err(e) = &r {
            self.fail(e);
        }
        r
    }

    fn fail(&mut self, e: &Error) {
        if let Some(a) = e.alert_to_send() {
            let body = [2, a.0];
            match &mut self.write {
                Some(w) => {
                    let _ = w.seal(record::ALERT, &body, &mut self.out);
                }
                None => record::plaintext(record::ALERT, 3, &body, &mut self.out),
            }
        }
        self.state = State::Failed;
    }

    fn process(&mut self) -> Result<(), Error> {
        while !self.peer_closed && self.plain_pos >= self.plain.len() {
            let Some(mut rec) = self.deframer.next()? else { break };
            let ty = rec.content_type();
            if ty == record::CHANGE_CIPHER_SPEC {
                self.on_ccs(&rec)?;
                continue;
            }
            let ty = match &mut self.read {
                Some(p) => {
                    if ty != record::APPLICATION_DATA {
                        return Err(Error::unexpected("unprotected record after keys"));
                    }
                    p.open(&mut rec)?
                }
                None => {
                    if ty == record::APPLICATION_DATA {
                        return Err(Error::unexpected("application data before keys"));
                    }
                    if rec.body.len() > MAX_PLAINTEXT {
                        return Err(Error::proto(Alert::RECORD_OVERFLOW, "plaintext record too long"));
                    }
                    ty
                }
            };
            self.on_record(ty, rec)?;
        }
        Ok(())
    }

    fn on_ccs(&mut self, rec: &RawRecord) -> Result<(), Error> {
        // RFC 8446, 5: un unico CCS de compatibilidad sin cifrar, solo durante el handshake.
        if self.ccs_seen || !self.is_handshaking() || rec.body != [1] {
            return Err(Error::unexpected("change_cipher_spec"));
        }
        self.ccs_seen = true;
        Ok(())
    }

    fn on_record(&mut self, ty: u8, rec: RawRecord) -> Result<(), Error> {
        let body = rec.body;
        if body.is_empty() {
            if ty != record::APPLICATION_DATA {
                return Err(Error::unexpected("empty record"));
            }
            self.empty_records += 1;
            if self.empty_records > MAX_EMPTY_RECORDS {
                return Err(Error::unexpected("too many empty records"));
            }
            return Ok(());
        }
        self.empty_records = 0;
        match ty {
            record::ALERT => self.on_alert(&body),
            record::HANDSHAKE => {
                self.hs_buf.extend_from_slice(&body);
                self.drain_handshake()
            }
            record::APPLICATION_DATA => {
                if self.state != State::Connected {
                    return Err(Error::unexpected("application data during handshake"));
                }
                if !self.hs_buf.is_empty() {
                    return Err(Error::unexpected("application data inside a handshake message"));
                }
                self.noise = 0;
                self.plain = body;
                self.plain_pos = 0;
                Ok(())
            }
            _ => Err(Error::unexpected("unexpected record type")),
        }
    }

    fn on_alert(&mut self, body: &[u8]) -> Result<(), Error> {
        if body.len() != 2 || !self.hs_buf.is_empty() {
            return Err(Error::decode("malformed alert"));
        }
        let a = Alert(body[1]);
        match a {
            // En el handshake (donde puede ir sin cifrar y cualquiera lo inyecta) es un corte.
            Alert::CLOSE_NOTIFY if self.is_handshaking() => Err(Error::UnexpectedEof),
            Alert::CLOSE_NOTIFY => {
                self.peer_closed = true;
                Ok(())
            }
            // Respuesta sin cifrar al primer ClientHello: el servidor no habla TLS 1.3. Solo aqui se
            // puede volver a otra implementacion; mas tarde (cifrada o tras un HelloRetryRequest) es
            // una alerta fatal mas.
            Alert::PROTOCOL_VERSION if self.state == State::ServerHello && !self.retried && self.read.is_none() => Err(Error::VersionRefused),
            // Aviso que precede a un cierre: se tolera como un registro mas.
            Alert::USER_CANCELED => {
                self.noise += 1;
                if self.noise > MAX_NOISE { Err(Error::unexpected("too many warnings")) } else { Ok(()) }
            }
            a => Err(Error::PeerAlert(a)),
        }
    }

    fn drain_handshake(&mut self) -> Result<(), Error> {
        loop {
            if self.hs_buf.len() < 4 {
                return Ok(());
            }
            let len = ((self.hs_buf[1] as usize) << 16) | ((self.hs_buf[2] as usize) << 8) | self.hs_buf[3] as usize;
            if len > MAX_MESSAGE {
                return Err(Error::proto(Alert::ILLEGAL_PARAMETER, "handshake message too long"));
            }
            if self.hs_buf.len() < 4 + len {
                if self.hs_buf.len() > MAX_MESSAGE + 4 {
                    return Err(Error::proto(Alert::ILLEGAL_PARAMETER, "handshake message too long"));
                }
                return Ok(());
            }
            let msg: Vec<u8> = self.hs_buf.drain(..4 + len).collect();
            if self.is_handshaking() {
                self.hs_total += msg.len();
                if self.hs_total > MAX_HANDSHAKE {
                    return Err(Error::proto(Alert::ILLEGAL_PARAMETER, "handshake too long"));
                }
            }
            let keys_change = self.on_handshake(&msg)?;
            // RFC 8446, 5.1: un mensaje no puede cruzar un cambio de claves.
            if keys_change && !self.hs_buf.is_empty() {
                return Err(Error::unexpected("handshake data across a key change"));
            }
        }
    }

    /// Procesa un mensaje de handshake completo; `true` si cambian las claves de lectura.
    fn on_handshake(&mut self, msg: &[u8]) -> Result<bool, Error> {
        let ty = msg[0];
        let body = &msg[4..];
        match (self.state, ty) {
            (State::ServerHello, hello::HANDSHAKE_SERVER_HELLO) => self.on_server_hello(msg),
            (State::EncryptedExtensions, HS_ENCRYPTED_EXTENSIONS) => self.on_encrypted_extensions(msg).map(|_| false),
            (State::CertificateOrRequest, HS_CERTIFICATE_REQUEST) => self.on_certificate_request(msg).map(|_| false),
            (State::CertificateOrRequest | State::Certificate, HS_CERTIFICATE) => self.on_certificate(msg).map(|_| false),
            (State::CertificateVerify, HS_CERTIFICATE_VERIFY) => self.on_certificate_verify(msg).map(|_| false),
            (State::Finished, HS_FINISHED) => self.on_finished(msg).map(|_| true),
            (State::Connected, HS_NEW_SESSION_TICKET) => self.on_ticket(body).map(|_| false),
            (State::Connected, HS_KEY_UPDATE) => self.on_key_update(body).map(|_| true),
            _ => Err(Error::unexpected("unexpected handshake message")),
        }
    }

    fn on_server_hello(&mut self, msg: &[u8]) -> Result<bool, Error> {
        let sh = ServerHello::parse(&msg[4..]).ok_or(Error::decode("malformed ServerHello"))?;
        match sh.negotiated().ok_or(Error::decode("malformed supported_versions"))? {
            Negotiated::Version(hello::TLS13) => {}
            Negotiated::Version(v) if v < hello::TLS13 && self.offer.versions.contains(&v) => {
                let downgrade = sh.random[24..] == *b"DOWNGRD\x01" || sh.random[24..] == *b"DOWNGRD\x00";
                return Err(self.legacy_hello(downgrade));
            }
            Negotiated::Version(_) => return Err(Error::illegal("version not offered")),
            Negotiated::Legacy { downgrade } => return Err(self.legacy_hello(downgrade)),
        }
        if sh.session_id != self.offer.session_id {
            return Err(Error::illegal("session id not echoed"));
        }
        if sh.compression != 0 {
            return Err(Error::illegal("compression"));
        }
        let suite = CipherSuite(sh.suite);
        let Some((aead, hash)) = suite.params().filter(|_| self.offer.suites.contains(&sh.suite)) else {
            return Err(Error::illegal("cipher suite not offered"));
        };
        if self.retry_suite.is_some_and(|s| s != sh.suite) {
            return Err(Error::illegal("cipher suite changed after HelloRetryRequest"));
        }
        if sh.retry {
            return self.on_retry(&sh, msg, hash).map(|_| false);
        }
        for (t, _) in &sh.exts {
            if !matches!(*t, EXT_SUPPORTED_VERSIONS | EXT_KEY_SHARE) {
                return Err(Error::proto(Alert::UNSUPPORTED_EXTENSION, "extension not allowed in ServerHello"));
            }
        }
        let ks = sh.ext(EXT_KEY_SHARE).ok_or(Error::proto(Alert::MISSING_EXTENSION, "no key_share"))?;
        let mut r = Reader::new(ks);
        let group = r.u16().ok_or(Error::decode("malformed key_share"))?;
        let peer = r.vec16().ok_or(Error::decode("malformed key_share"))?;
        if !r.is_empty() {
            return Err(Error::decode("malformed key_share"));
        }
        if self.retry_group.is_some_and(|g| g != group) {
            return Err(Error::illegal("key share group changed after HelloRetryRequest"));
        }
        let Some((_, share)) = self.shares.iter().find(|(g, _)| *g == group) else {
            return Err(Error::illegal("key share group not offered"));
        };
        let shared = share.agree(peer).ok_or(Error::illegal("invalid key share"))?;
        self.transcript.start(hash);
        self.transcript.add(msg);
        let secrets = HandshakeSecrets::new(hash, &shared.0, &self.transcript.current())?;
        self.read = Some(schedule::protection(aead, hash, &secrets.server.0)?);
        self.write = Some(schedule::protection(aead, hash, &secrets.client.0)?);
        self.secrets = Some(secrets);
        self.shares.clear();
        self.suite = suite;
        self.aead = aead;
        self.hash = hash;
        self.group = NamedGroup(group);
        self.state = State::EncryptedExtensions;
        Ok(true)
    }

    /// Error de un ServerHello de TLS 1.2 o anterior. Tras un HelloRetryRequest (que ya era de TLS
    /// 1.3) cambiar de version es ilegal y no se vuelve a otra implementacion.
    fn legacy_hello(&self, downgrade: bool) -> Error {
        if downgrade {
            Error::Downgrade
        } else if self.retried {
            Error::illegal("TLS 1.2 after HelloRetryRequest")
        } else {
            Error::Tls12Only
        }
    }

    fn on_retry(&mut self, sh: &ServerHello<'_>, msg: &[u8], hash: HashKind) -> Result<(), Error> {
        if self.retried {
            return Err(Error::unexpected("second HelloRetryRequest"));
        }
        self.retried = true;
        for (t, _) in &sh.exts {
            if !matches!(*t, EXT_SUPPORTED_VERSIONS | EXT_KEY_SHARE | EXT_COOKIE) {
                return Err(Error::proto(Alert::UNSUPPORTED_EXTENSION, "extension not allowed in HelloRetryRequest"));
            }
        }
        let cookie = match sh.ext(EXT_COOKIE) {
            Some(c) => {
                let mut r = Reader::new(c);
                let v = r.vec16().filter(|v| !v.is_empty() && r.is_empty()).ok_or(Error::decode("malformed cookie"))?;
                if v.len() > MAX_COOKIE {
                    return Err(Error::illegal("cookie too long"));
                }
                Some(v.to_vec())
            }
            None => None,
        };
        let group = match sh.ext(EXT_KEY_SHARE) {
            Some(d) => {
                let mut r = Reader::new(d);
                let g = r.u16().filter(|_| r.is_empty()).ok_or(Error::decode("malformed key_share"))?;
                if !self.offer.groups.contains(&g) || self.offer.shares.iter().any(|(s, _)| *s == g) {
                    return Err(Error::illegal("HelloRetryRequest asked for an unusable group"));
                }
                Some(g)
            }
            None => None,
        };
        if group.is_none() && cookie.is_none() {
            return Err(Error::illegal("HelloRetryRequest changes nothing"));
        }
        self.retry_suite = Some(sh.suite);
        self.retry_group = group;
        self.transcript.restart_for_retry(hash);
        self.transcript.add(msg);
        if let Some(g) = group {
            let share = self.new_share(NamedGroup(g))?;
            self.shares = vec![(g, share)];
        }
        if !self.offer.session_id.is_empty() && !self.ccs_sent {
            record::plaintext(record::CHANGE_CIPHER_SPEC, 3, &[1], &mut self.out);
            self.ccs_sent = true;
        }
        let (random, session_id) = (self.offer.random, self.offer.session_id.clone());
        self.send_hello(random, &session_id, cookie.as_deref(), 3)
    }

    fn on_encrypted_extensions(&mut self, msg: &[u8]) -> Result<(), Error> {
        let mut r = Reader::new(&msg[4..]);
        let exts = r.vec16().filter(|_| r.is_empty()).and_then(extensions).ok_or(Error::decode("malformed EncryptedExtensions"))?;
        for (i, (t, d)) in exts.iter().enumerate() {
            if exts[..i].iter().any(|(u, _)| u == t) {
                return Err(Error::illegal("duplicate extension"));
            }
            if !self.offer.ext_types.contains(t) {
                return Err(Error::proto(Alert::UNSUPPORTED_EXTENSION, "extension not offered"));
            }
            match *t {
                hello::EXT_SERVER_NAME if d.is_empty() => {}
                hello::EXT_SUPPORTED_GROUPS => {}
                EXT_ALPN => {
                    let mut a = Reader::new(d);
                    let list = a.vec16().filter(|_| a.is_empty()).ok_or(Error::decode("malformed ALPN"))?;
                    let mut l = Reader::new(list);
                    let p = l.vec8().filter(|p| !p.is_empty() && l.is_empty()).ok_or(Error::decode("malformed ALPN"))?;
                    if !self.offer.alpn.iter().any(|o| o == p) {
                        return Err(Error::illegal("ALPN protocol not offered"));
                    }
                    self.alpn = Some(p.to_vec());
                }
                hello::EXT_RECORD_SIZE_LIMIT => {
                    // RFC 8449: en TLS 1.3 el limite incluye el byte del tipo.
                    let mut a = Reader::new(d);
                    let v = a.u16().filter(|v| *v >= 64 && a.is_empty()).ok_or(Error::illegal("bad record_size_limit"))?;
                    self.send_limit = (v as usize - 1).min(MAX_PLAINTEXT);
                }
                _ => return Err(Error::proto(Alert::UNSUPPORTED_EXTENSION, "extension not allowed in EncryptedExtensions")),
            }
        }
        self.transcript.add(msg);
        self.state = State::CertificateOrRequest;
        Ok(())
    }

    fn on_certificate_request(&mut self, msg: &[u8]) -> Result<(), Error> {
        let mut r = Reader::new(&msg[4..]);
        let ctx = r.vec8().ok_or(Error::decode("malformed CertificateRequest"))?;
        let exts = r.vec16().filter(|_| r.is_empty()).and_then(extensions).ok_or(Error::decode("malformed CertificateRequest"))?;
        if !ctx.is_empty() {
            return Err(Error::illegal("certificate request context in handshake"));
        }
        if !exts.iter().any(|(t, _)| *t == hello::EXT_SIGNATURE_ALGORITHMS) {
            return Err(Error::proto(Alert::MISSING_EXTENSION, "CertificateRequest without signature_algorithms"));
        }
        self.cert_requested = true;
        self.transcript.add(msg);
        self.state = State::Certificate;
        Ok(())
    }

    fn on_certificate(&mut self, msg: &[u8]) -> Result<(), Error> {
        let mut r = Reader::new(&msg[4..]);
        let ctx = r.vec8().ok_or(Error::decode("malformed Certificate"))?;
        let list = r.vec24().filter(|_| r.is_empty()).ok_or(Error::decode("malformed Certificate"))?;
        if !ctx.is_empty() {
            return Err(Error::illegal("certificate context in handshake"));
        }
        let mut l = Reader::new(list);
        let mut chain = Vec::new();
        while !l.is_empty() {
            let der = l.vec24().filter(|c| !c.is_empty()).ok_or(Error::decode("malformed certificate entry"))?;
            let exts = l.vec16().and_then(extensions).ok_or(Error::decode("malformed certificate entry"))?;
            // No se ofrece ni OCSP ni SCT: ninguna extension por certificado es valida.
            if !exts.is_empty() {
                return Err(Error::proto(Alert::UNSUPPORTED_EXTENSION, "certificate entry extension not offered"));
            }
            if chain.len() == MAX_CHAIN {
                return Err(Error::proto(Alert::BAD_CERTIFICATE, "certificate chain too long"));
            }
            chain.push(der.to_vec());
        }
        if chain.is_empty() {
            return Err(Error::decode("empty certificate chain"));
        }
        let now =
            self.config.now.unwrap_or_else(|| std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map(|d| d.as_secs() as i64).unwrap_or(0));
        let verified = self.config.verifier.verify(&self.server_name, &chain, now).map_err(Error::Certificate)?;
        self.verified = Some(verified);
        self.peer_chain = chain;
        self.transcript.add(msg);
        self.state = State::CertificateVerify;
        Ok(())
    }

    fn on_certificate_verify(&mut self, msg: &[u8]) -> Result<(), Error> {
        let mut r = Reader::new(&msg[4..]);
        let scheme = r.u16().ok_or(Error::decode("malformed CertificateVerify"))?;
        let sig = r.vec16().filter(|_| r.is_empty()).ok_or(Error::decode("malformed CertificateVerify"))?;
        if !self.offer.sigalgs.contains(&scheme) {
            return Err(Error::illegal("signature scheme not offered"));
        }
        let leaf = Certificate::parse(&self.peer_chain[0]).map_err(|_| Error::Certificate(CertError::Invalid("unreadable leaf")))?;
        let key = leaf.public_key().ok_or(Error::Certificate(CertError::Invalid("unsupported public key")))?;
        let alg = match (scheme, &key) {
            (0x0403, PublicKey::Ec { curve: EcCurve::P256, .. }) => SigAlg::Ecdsa(HashKind::Sha256),
            (0x0503, PublicKey::Ec { curve: EcCurve::P384, .. }) => SigAlg::Ecdsa(HashKind::Sha384),
            (0x0804, PublicKey::Rsa { .. }) => SigAlg::RsaPss(HashKind::Sha256),
            (0x0805, PublicKey::Rsa { .. }) => SigAlg::RsaPss(HashKind::Sha384),
            (0x0806, PublicKey::Rsa { .. }) => SigAlg::RsaPss(HashKind::Sha512),
            // PKCS #1 v1.5 no vale en TLS 1.3 (RFC 8446, 4.2.3), y el esquema tiene que casar con la clave.
            _ => return Err(Error::illegal("signature scheme does not fit the certificate")),
        };
        let mut content = vec![0x20u8; 64];
        content.extend_from_slice(b"TLS 1.3, server CertificateVerify\0");
        content.extend_from_slice(&self.transcript.current());
        if !prim::verify(&key, alg, &content, sig) {
            return Err(Error::proto(Alert::DECRYPT_ERROR, "bad CertificateVerify signature"));
        }
        self.signature_scheme = scheme;
        self.transcript.add(msg);
        self.state = State::Finished;
        Ok(())
    }

    fn on_finished(&mut self, msg: &[u8]) -> Result<(), Error> {
        let secrets = self.secrets.take().ok_or(Error::proto(Alert::INTERNAL_ERROR, "no handshake secrets"))?;
        let hash = self.hash;
        if msg.len() - 4 != hash.output_len() || !schedule::finished_ok(hash, &secrets.server.0, &self.transcript.current(), &msg[4..])? {
            return Err(Error::proto(Alert::DECRYPT_ERROR, "bad server Finished"));
        }
        self.transcript.add(msg);
        let (c_ap, s_ap, _master) = secrets.application(&self.transcript.current())?;
        self.read = Some(schedule::protection(self.aead, hash, &s_ap.0)?);
        // Segundo vuelo del cliente, con las claves de handshake.
        if !self.offer.session_id.is_empty() && !self.ccs_sent {
            record::plaintext(record::CHANGE_CIPHER_SPEC, 3, &[1], &mut self.out);
            self.ccs_sent = true;
        }
        let mut w = self.write.take().ok_or(Error::proto(Alert::INTERNAL_ERROR, "no write keys"))?;
        if self.cert_requested {
            // Sin certificado de cliente: lista vacia y sin CertificateVerify (RFC 8446, 4.4.2).
            let m = [HS_CERTIFICATE, 0, 0, 4, 0, 0, 0, 0];
            self.transcript.add(&m);
            w.seal(record::HANDSHAKE, &m, &mut self.out)?;
        }
        let vd = schedule::finished(hash, &secrets.client.0, &self.transcript.current())?;
        let mut fin = vec![HS_FINISHED];
        put_vec(&mut fin, 3, |b| b.extend_from_slice(&vd.0));
        self.transcript.add(&fin);
        w.seal(record::HANDSHAKE, &fin, &mut self.out)?;
        self.write = Some(schedule::protection(self.aead, hash, &c_ap.0)?);
        self.read_traffic = Some(s_ap);
        self.write_traffic = Some(c_ap);
        self.state = State::Connected;
        Ok(())
    }

    fn noisy(&mut self) -> Result<(), Error> {
        self.noise += 1;
        if self.noise > MAX_NOISE { Err(Error::unexpected("too many post-handshake messages")) } else { Ok(()) }
    }

    fn on_ticket(&mut self, body: &[u8]) -> Result<(), Error> {
        self.noisy()?;
        let mut r = Reader::new(body);
        let lifetime = r.u32().ok_or(Error::decode("malformed NewSessionTicket"))?;
        let ok =
            r.u32().is_some() && r.vec8().is_some() && r.vec16().is_some_and(|t| !t.is_empty()) && r.vec16().and_then(extensions).is_some() && r.is_empty();
        if !ok {
            return Err(Error::decode("malformed NewSessionTicket"));
        }
        if lifetime > 604_800 {
            return Err(Error::illegal("ticket lifetime over seven days"));
        }
        // Sin reanudacion todavia: el ticket se descarta.
        Ok(())
    }

    fn on_key_update(&mut self, body: &[u8]) -> Result<(), Error> {
        self.noisy()?;
        let requested = match body {
            [0] => false,
            [1] => true,
            _ => return Err(Error::illegal("malformed KeyUpdate")),
        };
        let cur = self.read_traffic.take().ok_or(Error::proto(Alert::INTERNAL_ERROR, "no traffic secret"))?;
        let next = schedule::next_traffic(self.hash, &cur.0)?;
        self.read = Some(schedule::protection(self.aead, self.hash, &next.0)?);
        self.read_traffic = Some(next);
        if requested && !self.sent_close {
            self.update_write_keys(false)?;
        }
        Ok(())
    }

    /// Envia un KeyUpdate y renueva la clave de escritura.
    fn update_write_keys(&mut self, request_peer: bool) -> Result<(), Error> {
        let w = self.write.as_mut().ok_or(Error::proto(Alert::INTERNAL_ERROR, "no write keys"))?;
        w.seal(record::HANDSHAKE, &[HS_KEY_UPDATE, 0, 0, 1, request_peer as u8], &mut self.out)?;
        let cur = self.write_traffic.take().ok_or(Error::proto(Alert::INTERNAL_ERROR, "no traffic secret"))?;
        let next = schedule::next_traffic(self.hash, &cur.0)?;
        self.write = Some(schedule::protection(self.aead, self.hash, &next.0)?);
        self.write_traffic = Some(next);
        Ok(())
    }

    /// Lee texto claro recibido; 0 si no hay (mirar [`Client::wants_read`] y [`Client::peer_closed`]).
    pub fn read(&mut self, buf: &mut [u8]) -> usize {
        let avail = &self.plain[self.plain_pos..];
        let n = avail.len().min(buf.len());
        buf[..n].copy_from_slice(&avail[..n]);
        self.plain_pos += n;
        if self.plain_pos >= self.plain.len() {
            self.plain.clear();
            self.plain_pos = 0;
            // Lo que quedo en el buffer de entrada (otro registro completo) se procesa ya.
            if !self.peer_closed
                && self.state == State::Connected
                && let Err(e) = self.process()
            {
                self.fail(&e);
            }
        }
        n
    }

    /// Error que dejo el ultimo `read` al procesar lo que quedaba, si alguno.
    pub fn is_failed(&self) -> bool {
        self.state == State::Failed
    }

    /// Cifra `data` y lo deja en la cola de salida.
    pub fn write(&mut self, data: &[u8]) -> Result<(), Error> {
        if self.state != State::Connected || self.sent_close {
            return Err(Error::proto(Alert::INTERNAL_ERROR, "connection not writable"));
        }
        for chunk in data.chunks(self.send_limit) {
            if self.write.as_ref().is_some_and(|w| w.seq() >= KEY_UPDATE_AFTER) {
                self.update_write_keys(false)?;
            }
            let w = self.write.as_mut().ok_or(Error::proto(Alert::INTERNAL_ERROR, "no write keys"))?;
            w.seal(record::APPLICATION_DATA, chunk, &mut self.out)?;
        }
        Ok(())
    }

    /// Deja en la cola un `close_notify`; despues no se puede escribir.
    pub fn close(&mut self) {
        if self.sent_close || self.state == State::Failed {
            return;
        }
        self.sent_close = true;
        match &mut self.write {
            Some(w) => {
                let _ = w.seal(record::ALERT, &[1, 0], &mut self.out);
            }
            None => record::plaintext(record::ALERT, 3, &[1, 0], &mut self.out),
        }
    }
}
