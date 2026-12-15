//! Origenes (HTML Standard) y sitios para particionado y same-site.

use std::fmt;
use std::sync::atomic::{AtomicU64, Ordering};

use crate::host::Host;
use crate::parser::default_port;
use crate::psl;
use crate::url::Url;

static NEXT_OPAQUE: AtomicU64 = AtomicU64::new(1);

/// Origen: opaco (identificador unico de proceso) o tupla esquema/host/puerto.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum Origin {
    Opaque(u64),
    /// `port` es `None` cuando es el puerto por defecto del esquema.
    Tuple {
        scheme: String,
        host: Host,
        port: Option<u16>,
    },
}

fn host_registrable_domain(host: &Host) -> Option<&str> {
    match host {
        Host::Domain(d) => psl::registrable_domain(d),
        _ => None,
    }
}

fn hosts_same_site(a: &Host, b: &Host) -> bool {
    if a == b {
        return true;
    }
    match (host_registrable_domain(a), host_registrable_domain(b)) {
        (Some(x), Some(y)) => x == y,
        _ => false,
    }
}

fn is_loopback_host(host: &Host) -> bool {
    match host {
        Host::Ipv4(a) => a.is_loopback(),
        Host::Ipv6(a) => a.is_loopback(),
        Host::Domain(d) => {
            let d = d.strip_suffix('.').unwrap_or(d);
            d == "localhost" || d.ends_with(".localhost")
        }
        _ => false,
    }
}

impl Origin {
    /// Nuevo origen opaco, distinto de todos los anteriores.
    pub fn new_opaque() -> Origin {
        Origin::Opaque(NEXT_OPAQUE.fetch_add(1, Ordering::Relaxed))
    }

    pub fn is_opaque(&self) -> bool {
        matches!(self, Origin::Opaque(_))
    }

    /// Serializacion ASCII: `null` para opacos.
    pub fn serialize(&self) -> String {
        match self {
            Origin::Opaque(_) => "null".to_string(),
            Origin::Tuple { scheme, host, port } => {
                let port = port.filter(|p| Some(*p) != default_port(scheme));
                match port {
                    Some(p) => format!("{scheme}://{host}:{p}"),
                    None => format!("{scheme}://{host}"),
                }
            }
        }
    }

    pub fn same_origin(&self, other: &Origin) -> bool {
        self == other
    }

    /// Same-site con esquema (schemeful same-site).
    pub fn same_site(&self, other: &Origin) -> bool {
        match (self, other) {
            (Origin::Opaque(a), Origin::Opaque(b)) => a == b,
            (
                Origin::Tuple {
                    scheme: sa,
                    host: ha,
                    ..
                },
                Origin::Tuple {
                    scheme: sb,
                    host: hb,
                    ..
                },
            ) => sa == sb && hosts_same_site(ha, hb),
            _ => false,
        }
    }

    /// Same-site sin tener en cuenta el esquema.
    pub fn same_site_schemeless(&self, other: &Origin) -> bool {
        match (self, other) {
            (Origin::Opaque(a), Origin::Opaque(b)) => a == b,
            (Origin::Tuple { host: ha, .. }, Origin::Tuple { host: hb, .. }) => {
                hosts_same_site(ha, hb)
            }
            _ => false,
        }
    }

    /// Sitio ("obtain a site").
    pub fn site(&self) -> Site {
        Site::from_origin(self)
    }

    /// "Potentially trustworthy origin" (Secure Contexts).
    pub fn is_potentially_trustworthy(&self) -> bool {
        match self {
            Origin::Opaque(_) => false,
            Origin::Tuple { scheme, host, .. } => {
                matches!(scheme.as_str(), "https" | "wss" | "file") || is_loopback_host(host)
            }
        }
    }

    pub fn host(&self) -> Option<&Host> {
        match self {
            Origin::Tuple { host, .. } => Some(host),
            Origin::Opaque(_) => None,
        }
    }

    pub fn scheme(&self) -> Option<&str> {
        match self {
            Origin::Tuple { scheme, .. } => Some(scheme),
            Origin::Opaque(_) => None,
        }
    }

    pub fn port(&self) -> Option<u16> {
        match self {
            Origin::Tuple { port, .. } => *port,
            Origin::Opaque(_) => None,
        }
    }

    /// Dominio registrable (eTLD+1) del host, si lo tiene.
    pub fn registrable_domain(&self) -> Option<&str> {
        self.host().and_then(host_registrable_domain)
    }
}

impl fmt::Display for Origin {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.serialize())
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Hash)]
enum SiteInner {
    Opaque(u64),
    Tuple { scheme: String, host: Host },
}

/// Sitio: esquema mas dominio registrable (o el host si no tiene), u origen opaco.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub struct Site(SiteInner);

impl Site {
    pub fn from_url(u: &Url) -> Site {
        Site::from_origin(&u.origin())
    }

    pub fn from_origin(o: &Origin) -> Site {
        match o {
            Origin::Opaque(id) => Site(SiteInner::Opaque(*id)),
            Origin::Tuple { scheme, host, .. } => {
                let host = match host_registrable_domain(host) {
                    Some(rd) => Host::Domain(rd.to_string()),
                    None => host.clone(),
                };
                Site(SiteInner::Tuple {
                    scheme: scheme.clone(),
                    host,
                })
            }
        }
    }

    pub fn is_opaque(&self) -> bool {
        matches!(self.0, SiteInner::Opaque(_))
    }

    /// Serializacion: `https://example.com`, o `null` si es opaco.
    pub fn serialize(&self) -> String {
        self.to_string()
    }

    pub fn scheme(&self) -> Option<&str> {
        match &self.0 {
            SiteInner::Tuple { scheme, .. } => Some(scheme),
            SiteInner::Opaque(_) => None,
        }
    }

    pub fn host(&self) -> Option<&Host> {
        match &self.0 {
            SiteInner::Tuple { host, .. } => Some(host),
            SiteInner::Opaque(_) => None,
        }
    }

    /// Indica si `origin` pertenece a este sitio.
    pub fn contains(&self, origin: &Origin) -> bool {
        Site::from_origin(origin) == *self
    }
}

impl fmt::Display for Site {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        match &self.0 {
            SiteInner::Opaque(_) => f.write_str("null"),
            SiteInner::Tuple { scheme, host } => write!(f, "{scheme}://{host}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn o(s: &str) -> Origin {
        Url::parse(s).unwrap().origin()
    }

    #[test]
    fn serialization() {
        assert_eq!(
            o("https://example.com:443/a").serialize(),
            "https://example.com"
        );
        assert_eq!(
            o("http://example.com:8080/a").serialize(),
            "http://example.com:8080"
        );
        assert_eq!(o("http://[::1]/").serialize(), "http://[::1]");
        assert_eq!(o("data:text/plain,a").serialize(), "null");
        assert_eq!(
            o("blob:https://a.example/uuid").serialize(),
            "https://a.example"
        );
        let a = Origin::new_opaque();
        assert_ne!(a, Origin::new_opaque());
        assert!(a.same_origin(&a.clone()));
    }

    #[test]
    fn same_site() {
        assert!(o("https://a.example.com").same_site(&o("https://b.example.com:444")));
        assert!(!o("http://a.example.com").same_site(&o("https://a.example.com")));
        assert!(o("http://a.example.com").same_site_schemeless(&o("https://a.example.com")));
        assert!(!o("https://a.github.io").same_site(&o("https://b.github.io")));
        assert!(o("https://x.a.co.uk").same_site(&o("https://a.co.uk")));
        assert!(!o("https://a.co.uk").same_site(&o("https://b.co.uk")));
        assert!(o("https://127.0.0.1").same_site(&o("https://127.0.0.1:8443")));
        assert!(!o("https://127.0.0.1").same_site(&o("https://127.0.0.2")));
        assert!(!o("file:///a").same_site(&o("file:///a")));
    }

    #[test]
    fn sites() {
        assert_eq!(
            o("https://www.example.co.uk/x").site().serialize(),
            "https://example.co.uk"
        );
        assert_eq!(
            o("http://localhost:3000").site().serialize(),
            "http://localhost"
        );
        assert_eq!(
            o("https://192.168.0.1").site().serialize(),
            "https://192.168.0.1"
        );
        assert!(o("data:,x").site().is_opaque());
        assert_eq!(
            Site::from_url(&Url::parse("https://a.b.example.org/").unwrap()).to_string(),
            "https://example.org"
        );
    }

    #[test]
    fn trustworthy() {
        assert!(o("https://a.com").is_potentially_trustworthy());
        assert!(o("http://localhost:8000").is_potentially_trustworthy());
        assert!(o("http://foo.localhost").is_potentially_trustworthy());
        assert!(o("http://127.8.9.1").is_potentially_trustworthy());
        assert!(o("http://[::1]").is_potentially_trustworthy());
        assert!(!o("http://a.com").is_potentially_trustworthy());
        assert!(!o("data:,a").is_potentially_trustworthy());
        assert!(
            Url::parse("about:blank")
                .unwrap()
                .is_potentially_trustworthy()
        );
        assert!(
            Url::parse("file:///c:/x")
                .unwrap()
                .is_potentially_trustworthy()
        );
    }
}
