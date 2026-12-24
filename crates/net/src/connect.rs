//! DNS del sistema, Happy Eyeballs (RFC 8305) y clasificacion de direcciones.

use crate::error::{NetError, TimeoutPhase};
use crate::request::AddressSpace;
use std::io::{Read, Write};
use std::net::{IpAddr, Ipv4Addr, Ipv6Addr, SocketAddr, TcpStream, ToSocketAddrs};
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};
use std::sync::mpsc;
use std::time::{Duration, Instant};

/// Hilos de resolucion simultaneos (el resolvedor del sistema bloquea y no se puede cancelar).
const MAX_DNS_THREADS: usize = 8;
/// Direcciones que se prueban como mucho por conexion.
const MAX_ADDRESSES: usize = 8;
/// Retardo entre intentos de Happy Eyeballs.
const ATTEMPT_DELAY: Duration = Duration::from_millis(250);
/// Granularidad con la que se comprueba la cancelacion mientras se espera.
pub(crate) const POLL: Duration = Duration::from_millis(50);

/// Keepalive de TCP como Chrome (`kTCPKeepAliveSeconds`: 45 s de espera y 45 s entre sondeos).
/// Con los 10 sondeos de Windows, una conexion muerta (equipo suspendido, cambio de red) se
/// descubre a los 8 minutos de su ultimo byte.
const KEEPALIVE: Duration = Duration::from_secs(45);

static DNS_THREADS: AtomicUsize = AtomicUsize::new(0);

/// Clasifica una IP segun Private Network Access.
pub fn address_space(ip: IpAddr) -> AddressSpace {
    match ip {
        IpAddr::V4(v4) => v4_space(v4),
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return v4_space(v4);
            }
            if v6.is_loopback() || v6.is_unspecified() {
                AddressSpace::Local
            } else if is_v6_private(v6) {
                AddressSpace::Private
            } else {
                AddressSpace::Public
            }
        }
    }
}

/// Clasifica el extremo de una conexion: como [`address_space`], salvo los puertos de loopback
/// que una prueba declaro publicos ([`test_public_port`]).
pub(crate) fn socket_space(addr: SocketAddr) -> AddressSpace {
    #[cfg(any(test, feature = "pruebas"))]
    if addr.ip().is_loopback() && PUBLIC_PORTS.lock().map(|g| g.contains(&addr.port())).unwrap_or(false) {
        return AddressSpace::Public;
    }
    address_space(addr.ip())
}

#[cfg(any(test, feature = "pruebas"))]
static PUBLIC_PORTS: std::sync::Mutex<Vec<u16>> = std::sync::Mutex::new(Vec::new());

/// Solo pruebas (caracteristica `pruebas`): un servidor de 127.0.0.1 en `port` cuenta como de la
/// red publica, para probar la proteccion de red local sin salir del equipo.
#[cfg(any(test, feature = "pruebas"))]
pub fn test_public_port(port: u16) {
    if let Ok(mut g) = PUBLIC_PORTS.lock() {
        g.push(port);
    }
}

/// Solo pruebas (caracteristica `pruebas`): al servidor de 127.0.0.1 en `port` se le habla
/// HTTP/2 sin TLS, para probar de punta a punta con un servidor propio.
#[cfg(any(test, feature = "pruebas"))]
pub fn test_h2c_port(port: u16) {
    if let Ok(mut g) = H2C_PORTS.lock() {
        g.push(port);
    }
}

#[cfg(any(test, feature = "pruebas"))]
static H2C_PORTS: std::sync::Mutex<Vec<u16>> = std::sync::Mutex::new(Vec::new());

/// Si la conexion con `addr` habla HTTP/2 sin negociarlo (solo pruebas; ver `test_h2c_port`).
pub(crate) fn h2_prior_knowledge(addr: Option<SocketAddr>) -> bool {
    #[cfg(any(test, feature = "pruebas"))]
    if let Some(a) = addr {
        return a.ip().is_loopback() && H2C_PORTS.lock().map(|g| g.contains(&a.port())).unwrap_or(false);
    }
    let _ = addr;
    false
}

fn v4_space(ip: Ipv4Addr) -> AddressSpace {
    let o = ip.octets();
    if ip.is_loopback() || o[0] == 0 {
        // 0.0.0.0/8 llega a la maquina local en muchos sistemas: se trata como loopback.
        AddressSpace::Local
    } else if ip.is_private() || ip.is_link_local() || (o[0] == 100 && (o[1] & 0xc0) == 64) {
        AddressSpace::Private
    } else {
        AddressSpace::Public
    }
}

fn is_v6_private(ip: Ipv6Addr) -> bool {
    let s = ip.segments();
    (s[0] & 0xfe00) == 0xfc00 || (s[0] & 0xffc0) == 0xfe80 || (s[0] & 0xffc0) == 0xfec0
}

/// Resuelve `host` con el resolvedor del sistema, con plazo y cancelacion.
pub(crate) fn resolve(host: &str, port: u16, timeout: Duration, cancel: &AtomicBool) -> Result<Vec<SocketAddr>, NetError> {
    // Literales IP: sin DNS.
    let bare = host.trim_start_matches('[').trim_end_matches(']');
    if let Ok(ip) = bare.parse::<IpAddr>() {
        return Ok(vec![SocketAddr::new(ip, port)]);
    }
    let deadline = Instant::now() + timeout;
    // Espera a que haya hueco para un hilo de resolucion.
    loop {
        let cur = DNS_THREADS.load(Ordering::Acquire);
        if cur < MAX_DNS_THREADS && DNS_THREADS.compare_exchange(cur, cur + 1, Ordering::AcqRel, Ordering::Acquire).is_ok() {
            break;
        }
        if cancel.load(Ordering::Relaxed) {
            return Err(NetError::Cancelled);
        }
        if Instant::now() >= deadline {
            return Err(NetError::Timeout(TimeoutPhase::Dns));
        }
        std::thread::sleep(Duration::from_millis(10));
    }
    let (tx, rx) = mpsc::channel();
    let name = host.to_string();
    let spawned = std::thread::Builder::new().name("rsm-dns".into()).spawn(move || {
        let r = (name.as_str(), port).to_socket_addrs().map(|it| it.collect::<Vec<_>>());
        DNS_THREADS.fetch_sub(1, Ordering::AcqRel);
        let _ = tx.send(r);
    });
    if spawned.is_err() {
        DNS_THREADS.fetch_sub(1, Ordering::AcqRel);
        return Err(NetError::Io(std::io::ErrorKind::OutOfMemory));
    }
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(NetError::Cancelled);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(NetError::Timeout(TimeoutPhase::Dns));
        }
        match rx.recv_timeout(POLL.min(deadline - now)) {
            Ok(Ok(v)) if !v.is_empty() => return Ok(v),
            Ok(_) => return Err(NetError::Dns(host.to_string())),
            Err(mpsc::RecvTimeoutError::Timeout) => continue,
            Err(mpsc::RecvTimeoutError::Disconnected) => return Err(NetError::Dns(host.to_string())),
        }
    }
}

/// Ordena alternando familias empezando por la primera devuelta (RFC 8305, seccion 4).
fn interleave(addrs: Vec<SocketAddr>) -> Vec<SocketAddr> {
    let first_v6 = addrs.first().map(|a| a.is_ipv6()).unwrap_or(false);
    let (mut a, mut b): (Vec<_>, Vec<_>) = addrs.into_iter().partition(|x| x.is_ipv6() == first_v6);
    a.reverse();
    b.reverse();
    let mut out = Vec::new();
    while out.len() < MAX_ADDRESSES {
        match (a.pop(), b.pop()) {
            (None, None) => break,
            (x, y) => {
                out.extend(x);
                if out.len() < MAX_ADDRESSES {
                    out.extend(y);
                }
            }
        }
    }
    out
}

/// Conecta con la primera direccion que responda (Happy Eyeballs).
/// `allowed` decide por IP ya resuelta si se puede usar (proteccion de red local).
pub(crate) fn connect(addrs: Vec<SocketAddr>, timeout: Duration, cancel: &AtomicBool, allowed: &dyn Fn(SocketAddr) -> bool) -> Result<TcpStream, NetError> {
    let total = addrs.len();
    let addrs: Vec<SocketAddr> = interleave(addrs.into_iter().filter(|a| allowed(*a)).collect());
    if addrs.is_empty() {
        return Err(if total > 0 { NetError::Blocked(crate::error::BlockReason::LocalNetwork) } else { NetError::Connect(std::io::ErrorKind::NotFound) });
    }
    let deadline = Instant::now() + timeout;
    let (tx, rx) = mpsc::channel::<Result<TcpStream, std::io::Error>>();
    let mut next = 0usize;
    let mut in_flight = 0usize;
    let mut last_err = std::io::ErrorKind::ConnectionRefused;
    let mut next_start = Instant::now();
    loop {
        if cancel.load(Ordering::Relaxed) {
            return Err(NetError::Cancelled);
        }
        let now = Instant::now();
        if now >= deadline {
            return Err(NetError::Timeout(TimeoutPhase::Connect));
        }
        if next < addrs.len() && (now >= next_start || in_flight == 0) {
            let addr = addrs[next];
            next += 1;
            let tx = tx.clone();
            let remaining = deadline - now;
            let ok = std::thread::Builder::new()
                .name("rsm-connect".into())
                .spawn(move || {
                    let _ = tx.send(TcpStream::connect_timeout(&addr, remaining));
                })
                .is_ok();
            if ok {
                in_flight += 1;
            }
            next_start = Instant::now() + ATTEMPT_DELAY;
        }
        if in_flight == 0 && next >= addrs.len() {
            return Err(NetError::Connect(last_err));
        }
        let wait = if next < addrs.len() { next_start.saturating_duration_since(Instant::now()) } else { POLL };
        match rx.recv_timeout(wait.clamp(Duration::from_millis(1), POLL)) {
            Ok(Ok(s)) => {
                let _ = s.set_nodelay(true);
                // Si no se puede poner, la conexion sirve igual.
                let _ = rsm_sys::net::set_keepalive(&s, KEEPALIVE, KEEPALIVE);
                return Ok(s);
            }
            Ok(Err(e)) => {
                in_flight -= 1;
                last_err = e.kind();
                // Un fallo rapido adelanta el siguiente intento.
                next_start = Instant::now();
            }
            Err(_) => {}
        }
    }
}

/// Transporte: TCP sin cifrar, TLS de Schannel o TLS 1.3 propio (`crate::tls`).
pub(crate) enum Stream {
    Plain(TcpStream),
    Tls(Box<rsm_sys::tls::TlsStream<TcpStream>>),
    Own(Box<crate::tls::OwnStream>),
}

/// Lo que hay por leer en un socket en reposo.
#[derive(PartialEq, Eq)]
enum Pending {
    Nothing,
    Data,
}

impl Stream {
    pub(crate) fn tcp(&self) -> &TcpStream {
        match self {
            Stream::Plain(s) => s,
            Stream::Tls(t) => t.get_ref(),
            Stream::Own(t) => t.stream.get_ref(),
        }
    }

    /// Datos de seguridad de la conexion (`None` sin TLS).
    pub(crate) fn tls_info(&self) -> Option<&rsm_sys::tls::ConnectionInfo> {
        match self {
            Stream::Plain(_) => None,
            Stream::Tls(t) => Some(t.info()),
            Stream::Own(t) => Some(&t.info),
        }
    }

    pub(crate) fn set_read_timeout(&self, d: Option<Duration>) {
        let _ = self.tcp().set_read_timeout(d);
    }

    /// Seguro que no ha llegado nada: leer ahora esperaria.
    pub(crate) fn nothing_to_read(&self) -> bool {
        self.peek() == Some(Pending::Nothing)
    }

    /// Una conexion en reposo es inservible si el servidor la cerro o envio algo sin pedirlo.
    pub(crate) fn is_stale(&self) -> bool {
        self.peek() != Some(Pending::Nothing)
    }

    /// Hay algo que leer (datos o el cierre), sin esperar.
    pub(crate) fn has_input(&self) -> bool {
        self.peek() != Some(Pending::Nothing)
    }

    /// El otro extremo cerro (o la conexion fallo); lo que quede por leer no cuenta.
    pub(crate) fn is_closed(&self) -> bool {
        self.peek().is_none()
    }

    /// Que hay por leer en el socket, sin esperar; `None` si esta cerrado o fallo.
    fn peek(&self) -> Option<Pending> {
        let tcp = self.tcp();
        tcp.set_nonblocking(true).ok()?;
        let mut b = [0u8; 1];
        let found = match tcp.peek(&mut b) {
            Ok(0) => None,
            Ok(_) => Some(Pending::Data),
            Err(e) if e.kind() == std::io::ErrorKind::WouldBlock => Some(Pending::Nothing),
            Err(_) => None,
        };
        tcp.set_nonblocking(false).ok()?;
        found
    }

    pub(crate) fn shutdown(&mut self) {
        match self {
            Stream::Tls(t) => {
                let _ = t.shutdown();
            }
            Stream::Own(t) => {
                let _ = t.stream.shutdown();
            }
            Stream::Plain(_) => {}
        }
        let _ = self.tcp().shutdown(std::net::Shutdown::Both);
    }
}

impl Read for Stream {
    fn read(&mut self, buf: &mut [u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.read(buf),
            Stream::Tls(t) => t.read(buf),
            Stream::Own(t) => t.stream.read(buf),
        }
    }
}

impl Write for Stream {
    fn write(&mut self, buf: &[u8]) -> std::io::Result<usize> {
        match self {
            Stream::Plain(s) => s.write(buf),
            Stream::Tls(t) => t.write(buf),
            Stream::Own(t) => t.stream.write(buf),
        }
    }
    fn flush(&mut self) -> std::io::Result<()> {
        match self {
            Stream::Plain(s) => s.flush(),
            Stream::Tls(t) => t.flush(),
            Stream::Own(t) => t.stream.flush(),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn closed_is_not_the_same_as_pending_data() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let s = Stream::Plain(std::net::TcpStream::connect(l.local_addr().unwrap()).unwrap());
        let (mut peer, _) = l.accept().unwrap();
        assert!(!s.is_stale() && !s.is_closed());
        peer.write_all(b"x").unwrap();
        let mut b = [0u8; 1];
        assert_eq!(s.tcp().peek(&mut b).unwrap(), 1);
        assert!(s.is_stale() && !s.is_closed());
        drop(peer);
        assert_eq!(s.tcp().try_clone().unwrap().read(&mut b).unwrap(), 1);
        assert_eq!(s.tcp().peek(&mut b).unwrap(), 0);
        assert!(s.is_stale() && s.is_closed());
    }

    #[test]
    fn spaces() {
        let p = |s: &str| address_space(s.parse().unwrap());
        assert_eq!(p("127.0.0.1"), AddressSpace::Local);
        assert_eq!(p("0.0.0.0"), AddressSpace::Local);
        assert_eq!(p("::1"), AddressSpace::Local);
        assert_eq!(p("::ffff:127.0.0.1"), AddressSpace::Local);
        assert_eq!(p("10.1.2.3"), AddressSpace::Private);
        assert_eq!(p("192.168.1.1"), AddressSpace::Private);
        assert_eq!(p("172.20.0.1"), AddressSpace::Private);
        assert_eq!(p("169.254.1.1"), AddressSpace::Private);
        assert_eq!(p("fd00::1"), AddressSpace::Private);
        assert_eq!(p("fe80::1"), AddressSpace::Private);
        assert_eq!(p("::ffff:192.168.0.1"), AddressSpace::Private);
        assert_eq!(p("8.8.8.8"), AddressSpace::Public);
        assert_eq!(p("2606:4700::1"), AddressSpace::Public);
    }

    #[test]
    fn interleaving() {
        let v: Vec<SocketAddr> = ["[::1]:1", "[::2]:1", "1.1.1.1:1", "1.1.1.2:1"].iter().map(|s| s.parse().unwrap()).collect();
        let o = interleave(v);
        assert!(o[0].is_ipv6() && o[1].is_ipv4() && o[2].is_ipv6() && o[3].is_ipv4());
    }

    #[test]
    fn happy_eyeballs_skips_dead_address() {
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let good = l.local_addr().unwrap();
        // Un puerto cerrado en loopback falla rapido; el bueno debe ganar.
        let dead = std::net::TcpListener::bind("127.0.0.1:0").unwrap().local_addr().unwrap();
        let cancel = AtomicBool::new(false);
        let s = connect(vec![dead, good], Duration::from_secs(5), &cancel, &|_| true).unwrap();
        assert_eq!(s.peer_addr().unwrap(), good);
        assert_eq!(rsm_sys::net::keepalive(&s).unwrap(), Some((KEEPALIVE, KEEPALIVE)), "toda conexion lleva keepalive");
        let blocked = connect(vec![good], Duration::from_secs(5), &cancel, &|_| false);
        assert!(matches!(blocked, Err(NetError::Blocked(_))));
    }
}
