//! ClientHello y ServerHello (RFC 8446, 4.1): construccion de lo que se ofrece y lectura estricta
//! de la respuesta.
//!
//! Lo ofrecido se vuelve a leer del ClientHello que se envio ([`Offer::parse`]): es la unica
//! fuente de verdad para validar al servidor (suites, grupos, firmas, ALPN y extensiones).

use crate::codec::{Reader, extensions, put_u16, put_vec};

pub const EXT_SERVER_NAME: u16 = 0;
pub const EXT_SUPPORTED_GROUPS: u16 = 10;
pub const EXT_EC_POINT_FORMATS: u16 = 11;
pub const EXT_SIGNATURE_ALGORITHMS: u16 = 13;
pub const EXT_ALPN: u16 = 16;
pub const EXT_RECORD_SIZE_LIMIT: u16 = 28;
pub const EXT_SUPPORTED_VERSIONS: u16 = 43;
pub const EXT_COOKIE: u16 = 44;
pub const EXT_PSK_MODES: u16 = 45;
pub const EXT_KEY_SHARE: u16 = 51;

pub const TLS13: u16 = 0x0304;
pub const TLS12: u16 = 0x0303;

/// Grupos de intercambio de claves.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub struct NamedGroup(pub u16);

impl NamedGroup {
    pub const SECP256R1: NamedGroup = NamedGroup(0x0017);
    pub const SECP384R1: NamedGroup = NamedGroup(0x0018);
    pub const X25519: NamedGroup = NamedGroup(0x001d);

    pub fn name(self) -> &'static str {
        match self.0 {
            0x0017 => "P-256",
            0x0018 => "P-384",
            0x001d => "X25519",
            _ => "unknown",
        }
    }
}

/// Esquemas de firma que se ofrecen, en el orden de Chrome (RFC 8446, 4.2.3).
pub const SIGNATURE_SCHEMES: &[u16] = &[0x0403, 0x0804, 0x0401, 0x0503, 0x0805, 0x0501, 0x0806, 0x0601];

/// Suites de TLS 1.2 que se ofrecen detras de las de TLS 1.3, como cualquier cliente que tambien habla
/// TLS 1.2: con ellas un servidor que solo tiene TLS 1.2 contesta con un ServerHello de TLS 1.2 (y
/// `Error::Tls12Only`, para que quien llama use otra implementacion) en lugar de con una alerta
/// `handshake_failure`. Este cliente nunca las negocia: un ServerHello de TLS 1.3 con una de ellas se
/// rechaza. ECDHE con AES-GCM y ChaCha20-Poly1305, y ECDHE y RSA con AES-CBC para los servidores viejos.
pub const TLS12_SUITES: &[u16] = &[0xc02b, 0xc02f, 0xc02c, 0xc030, 0xcca9, 0xcca8, 0xc013, 0xc014, 0x009c, 0x009d, 0x002f, 0x0035];

/// `random` de un HelloRetryRequest (RFC 8446, 4.1.3): SHA-256 de "HelloRetryRequest".
pub const HRR_RANDOM: [u8; 32] = [
    0xcf, 0x21, 0xad, 0x74, 0xe5, 0x9a, 0x61, 0x11, 0xbe, 0x1d, 0x8c, 0x02, 0x1e, 0x65, 0xb8, 0x91, 0xc2, 0xa2, 0x11, 0x16, 0x7a, 0xbb, 0x8c, 0x5e, 0x07, 0x9e,
    0x09, 0xe2, 0xc8, 0xa8, 0x33, 0x9c,
];

/// Final del `random` de un servidor con TLS 1.3 que negocia TLS 1.2 o anterior (RFC 8446, 4.1.3).
const DOWNGRADE_12: [u8; 8] = *b"DOWNGRD\x01";
const DOWNGRADE_11: [u8; 8] = *b"DOWNGRD\x00";

pub const HANDSHAKE_CLIENT_HELLO: u8 = 1;
pub const HANDSHAKE_SERVER_HELLO: u8 = 2;

/// Lo que hace falta para escribir un ClientHello.
pub(crate) struct HelloParams<'a> {
    pub random: [u8; 32],
    pub session_id: &'a [u8],
    pub server_name: Option<&'a str>,
    pub alpn: &'a [Vec<u8>],
    pub suites: &'a [u16],
    pub groups: &'a [u16],
    pub shares: &'a [(u16, Vec<u8>)],
    pub cookie: Option<&'a [u8]>,
}

fn ext(out: &mut Vec<u8>, ty: u16, f: impl FnOnce(&mut Vec<u8>)) {
    put_u16(out, ty);
    put_vec(out, 2, f);
}

/// Mensaje ClientHello completo (con su cabecera de handshake).
pub(crate) fn client_hello(p: &HelloParams<'_>) -> Vec<u8> {
    let mut m = vec![HANDSHAKE_CLIENT_HELLO];
    put_vec(&mut m, 3, |b| {
        put_u16(b, TLS12);
        b.extend_from_slice(&p.random);
        put_vec(b, 1, |s| s.extend_from_slice(p.session_id));
        put_vec(b, 2, |s| {
            for &c in p.suites.iter().chain(TLS12_SUITES) {
                put_u16(s, c);
            }
        });
        // Compresion: solo `null`.
        b.extend_from_slice(&[1, 0]);
        put_vec(b, 2, |e| {
            if let Some(name) = p.server_name {
                ext(e, EXT_SERVER_NAME, |d| {
                    put_vec(d, 2, |l| {
                        l.push(0);
                        put_vec(l, 2, |n| n.extend_from_slice(name.as_bytes()));
                    })
                });
            }
            ext(e, EXT_SUPPORTED_GROUPS, |d| {
                put_vec(d, 2, |l| {
                    for &g in p.groups {
                        put_u16(l, g);
                    }
                })
            });
            // Para los servidores de TLS 1.2 con ECDHE: solo puntos sin comprimir.
            ext(e, EXT_EC_POINT_FORMATS, |d| put_vec(d, 1, |l| l.push(0)));
            ext(e, EXT_SIGNATURE_ALGORITHMS, |d| {
                put_vec(d, 2, |l| {
                    for &s in SIGNATURE_SCHEMES {
                        put_u16(l, s);
                    }
                })
            });
            if !p.alpn.is_empty() {
                ext(e, EXT_ALPN, |d| {
                    put_vec(d, 2, |l| {
                        for a in p.alpn {
                            put_vec(l, 1, |n| n.extend_from_slice(a));
                        }
                    })
                });
            }
            ext(e, EXT_KEY_SHARE, |d| {
                put_vec(d, 2, |l| {
                    for (g, k) in p.shares {
                        put_u16(l, *g);
                        put_vec(l, 2, |n| n.extend_from_slice(k));
                    }
                })
            });
            // Solo con (EC)DHE: lo que admite la reanudacion sin perder el secreto hacia delante.
            ext(e, EXT_PSK_MODES, |d| d.extend_from_slice(&[1, 1]));
            ext(e, EXT_SUPPORTED_VERSIONS, |d| put_vec(d, 1, |l| put_u16(l, TLS13)));
            if let Some(c) = p.cookie {
                ext(e, EXT_COOKIE, |d| put_vec(d, 2, |l| l.extend_from_slice(c)));
            }
        });
    });
    m
}

/// Lo ofrecido en un ClientHello.
#[derive(Clone, Debug, Default)]
pub(crate) struct Offer {
    pub random: [u8; 32],
    pub session_id: Vec<u8>,
    pub suites: Vec<u16>,
    pub ext_types: Vec<u16>,
    pub groups: Vec<u16>,
    /// Grupos con `key_share`, en orden.
    pub shares: Vec<(u16, Vec<u8>)>,
    pub sigalgs: Vec<u16>,
    pub alpn: Vec<Vec<u8>>,
    pub versions: Vec<u16>,
}

impl Offer {
    /// Lee un ClientHello (mensaje con cabecera). `None` si esta mal formado.
    pub(crate) fn parse(msg: &[u8]) -> Option<Offer> {
        let mut r = Reader::new(msg);
        if r.u8()? != HANDSHAKE_CLIENT_HELLO {
            return None;
        }
        let mut b = Reader::new(r.vec24()?);
        if !r.is_empty() || b.u16()? != TLS12 {
            return None;
        }
        let mut o = Offer::default();
        o.random.copy_from_slice(b.take(32)?);
        o.session_id = b.vec8()?.to_vec();
        let mut s = Reader::new(b.vec16()?);
        while !s.is_empty() {
            o.suites.push(s.u16()?);
        }
        b.vec8()?;
        let exts = extensions(b.vec16()?)?;
        if !b.is_empty() {
            return None;
        }
        for (t, d) in exts {
            if o.ext_types.contains(&t) {
                return None;
            }
            o.ext_types.push(t);
            let mut d = Reader::new(d);
            match t {
                EXT_SUPPORTED_GROUPS => {
                    let mut l = Reader::new(d.vec16()?);
                    while !l.is_empty() {
                        o.groups.push(l.u16()?);
                    }
                }
                EXT_SIGNATURE_ALGORITHMS => {
                    let mut l = Reader::new(d.vec16()?);
                    while !l.is_empty() {
                        o.sigalgs.push(l.u16()?);
                    }
                }
                EXT_ALPN => {
                    let mut l = Reader::new(d.vec16()?);
                    while !l.is_empty() {
                        o.alpn.push(l.vec8()?.to_vec());
                    }
                }
                EXT_KEY_SHARE => {
                    let mut l = Reader::new(d.vec16()?);
                    while !l.is_empty() {
                        let g = l.u16()?;
                        o.shares.push((g, l.vec16()?.to_vec()));
                    }
                }
                EXT_SUPPORTED_VERSIONS => {
                    let mut l = Reader::new(d.vec8()?);
                    while !l.is_empty() {
                        o.versions.push(l.u16()?);
                    }
                }
                _ => {}
            }
        }
        Some(o)
    }
}

/// ServerHello o HelloRetryRequest leido.
#[derive(Debug)]
pub(crate) struct ServerHello<'a> {
    pub retry: bool,
    pub random: &'a [u8],
    pub session_id: &'a [u8],
    pub suite: u16,
    pub compression: u8,
    /// Extensiones (tipo, datos) en el orden recibido, sin duplicados.
    pub exts: Vec<(u16, &'a [u8])>,
}

/// Version que el ServerHello anuncia o deja ver.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Negotiated {
    /// `supported_versions` con esta version.
    Version(u16),
    /// Sin `supported_versions`: TLS 1.2 o anterior; `true` si el `random` lleva la marca de rebaja.
    Legacy { downgrade: bool },
}

impl<'a> ServerHello<'a> {
    /// Lee el contenido de un mensaje ServerHello (sin la cabecera de handshake).
    pub(crate) fn parse(body: &'a [u8]) -> Option<ServerHello<'a>> {
        let mut r = Reader::new(body);
        if r.u16()? != TLS12 {
            // `legacy_version` siempre es 0x0303; un servidor de TLS 1.1 contesta otra cosa.
            return None;
        }
        let random = r.take(32)?;
        let session_id = r.vec8()?;
        if session_id.len() > 32 {
            return None;
        }
        let suite = r.u16()?;
        let compression = r.u8()?;
        // Un ServerHello de TLS 1.2 puede venir sin extensiones.
        let exts = if r.is_empty() { Vec::new() } else { extensions(r.vec16()?)? };
        if !r.is_empty() {
            return None;
        }
        for (i, (t, _)) in exts.iter().enumerate() {
            if exts[..i].iter().any(|(u, _)| u == t) {
                return None;
            }
        }
        Some(ServerHello { retry: random == HRR_RANDOM, random, session_id, suite, compression, exts })
    }

    pub(crate) fn ext(&self, ty: u16) -> Option<&'a [u8]> {
        self.exts.iter().find(|(t, _)| *t == ty).map(|(_, d)| *d)
    }

    pub(crate) fn negotiated(&self) -> Option<Negotiated> {
        match self.ext(EXT_SUPPORTED_VERSIONS) {
            Some(d) => {
                let mut r = Reader::new(d);
                let v = r.u16()?;
                r.is_empty().then_some(Negotiated::Version(v))
            }
            None => {
                let tail = &self.random[24..];
                Some(Negotiated::Legacy { downgrade: tail == DOWNGRADE_12 || tail == DOWNGRADE_11 })
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn hello_ida_y_vuelta() {
        let shares = vec![(NamedGroup::X25519.0, vec![9u8; 32])];
        let alpn = vec![b"h2".to_vec(), b"http/1.1".to_vec()];
        let m = client_hello(&HelloParams {
            random: [7; 32],
            session_id: &[1; 32],
            server_name: Some("example.com"),
            alpn: &alpn,
            suites: &[0x1301, 0x1302, 0x1303],
            groups: &[0x1d, 0x17, 0x18],
            shares: &shares,
            cookie: Some(b"galleta"),
        });
        let o = Offer::parse(&m).unwrap();
        assert_eq!(o.random, [7; 32]);
        assert_eq!(o.session_id, vec![1; 32]);
        assert_eq!(o.suites, [&[0x1301, 0x1302, 0x1303][..], TLS12_SUITES].concat());
        assert_eq!(o.groups, vec![0x1d, 0x17, 0x18]);
        assert_eq!(o.shares, shares);
        assert_eq!(o.sigalgs, SIGNATURE_SCHEMES);
        assert_eq!(o.alpn, alpn);
        assert_eq!(o.versions, vec![TLS13]);
        assert_eq!(
            o.ext_types,
            vec![
                EXT_SERVER_NAME,
                EXT_SUPPORTED_GROUPS,
                EXT_EC_POINT_FORMATS,
                EXT_SIGNATURE_ALGORITHMS,
                EXT_ALPN,
                EXT_KEY_SHARE,
                EXT_PSK_MODES,
                EXT_SUPPORTED_VERSIONS,
                EXT_COOKIE
            ]
        );
        // Truncado o con basura detras: no se lee.
        assert!(Offer::parse(&m[..m.len() - 1]).is_none());
        let mut extra = m.clone();
        extra.push(0);
        assert!(Offer::parse(&extra).is_none());
    }

    #[test]
    fn server_hello_y_rebaja() {
        let mut b = vec![3, 3];
        b.extend_from_slice(&[0; 24]);
        b.extend_from_slice(b"DOWNGRD\x01");
        b.extend_from_slice(&[0, 0x13, 0x01, 0]);
        let sh = ServerHello::parse(&b).unwrap();
        assert!(!sh.retry);
        assert_eq!(sh.negotiated(), Some(Negotiated::Legacy { downgrade: true }));
        let mut c = b.clone();
        c[30] = b'X';
        assert_eq!(ServerHello::parse(&c).unwrap().negotiated(), Some(Negotiated::Legacy { downgrade: false }));
        // Extension duplicada.
        let mut d = b.clone();
        d.extend_from_slice(&[0, 12, 0, 43, 0, 2, 3, 4, 0, 43, 0, 2, 3, 4]);
        assert!(ServerHello::parse(&d).is_none());
        let mut e = b.clone();
        e.extend_from_slice(&[0, 6, 0, 43, 0, 2, 3, 4]);
        assert_eq!(ServerHello::parse(&e).unwrap().negotiated(), Some(Negotiated::Version(TLS13)));
        let mut hrr = vec![3, 3];
        hrr.extend_from_slice(&HRR_RANDOM);
        hrr.extend_from_slice(&[0, 0x13, 0x01, 0, 0, 0]);
        assert!(ServerHello::parse(&hrr).unwrap().retry);
    }
}
