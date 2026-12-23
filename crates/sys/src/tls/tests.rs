use super::*;
use std::net::{TcpListener, TcpStream};
use std::thread;
use std::time::Duration;

#[test]
fn alpn_codificado() {
    let b = alpn_buffer(&[b"h2", b"http/1.1"]).unwrap();
    // u32 tamano de la lista + 6, i32 ALPN=2, u16 tamano, lista.
    let list = b"\x02h2\x08http/1.1";
    assert_eq!(&b[0..4], &((list.len() + 6) as u32).to_le_bytes());
    assert_eq!(&b[4..8], &2i32.to_le_bytes());
    assert_eq!(&b[8..10], &(list.len() as u16).to_le_bytes());
    assert_eq!(&b[10..], list);
    assert!(alpn_buffer(&[]).unwrap().is_empty());
    assert!(alpn_buffer(&[b""]).is_err());
    assert!(alpn_buffer(&[&[b'a'; 256][..]]).is_err());
}

#[test]
fn el_buffer_de_entrada_no_es_texto_claro() {
    let d = ffi::SECBUFFER_DATA;
    let e = ffi::SECBUFFER_EMPTY;
    // close_notify: Schannel deja el primer buffer como DATA con el registro cifrado.
    let cierre = [(d, 0, 24, false), (e, 0, 0, true), (e, 0, 0, true), (e, 0, 0, true)];
    assert_eq!(decrypted_parts(&cierre, 24), Some((vec![], 0)));
    // Registro normal con otro detras.
    let datos =
        [(ffi::SECBUFFER_STREAM_HEADER, 0, 5, false), (d, 5, 10, false), (ffi::SECBUFFER_STREAM_TRAILER, 15, 16, false), (ffi::SECBUFFER_EXTRA, 31, 7, false)];
    assert_eq!(decrypted_parts(&datos, 38), Some((vec![(5, 10)], 7)));
    // Un tramo fuera de la entrada.
    let fuera = [(e, 0, 0, true), (d, 30, 10, false), (e, 0, 0, true), (e, 0, 0, true)];
    assert_eq!(decrypted_parts(&fuera, 38), None);
}

#[test]
fn filetime() {
    // 2000-01-01T00:00:00Z
    let t: u64 = 125_911_584_000_000_000;
    let ft = ffi::FILETIME { dwLowDateTime: t as u32, dwHighDateTime: (t >> 32) as u32 };
    assert_eq!(filetime_to_unix(ft), 946_684_800);
}

#[test]
fn nombre_no_valido() {
    let (a, _b) = pair();
    for n in ["", "a b", "dom\u{e9}.es", "x\0y"] {
        let r = TlsStream::connect(a.try_clone().unwrap(), n, &[]);
        assert!(matches!(r, Err(TlsError::Protocol(_))), "{n:?}");
    }
    let largo = "a".repeat(300);
    assert!(matches!(TlsStream::connect(a, &largo, &[]), Err(TlsError::Protocol(_))));
}

/// El ClientHello pide la respuesta OCSP grapada (extension `status_request`, 5).
#[test]
fn el_client_hello_pide_ocsp_grapado() {
    let (a, mut b) = pair();
    let cliente = thread::spawn(move || TlsStream::connect(a, "localhost", &[]).is_err());
    let mut hello = vec![0u8; 5];
    b.read_exact(&mut hello).unwrap();
    hello.resize(5 + u16::from_be_bytes([hello[3], hello[4]]) as usize, 0);
    b.read_exact(&mut hello[5..]).unwrap();
    drop(b);
    assert!(cliente.join().unwrap());
    let u16_en = |i: usize| u16::from_be_bytes([hello[i], hello[i + 1]]) as usize;
    // Registro (5), cabecera del mensaje (4), version (2) y aleatorio (32); despues sesion, suites y compresion.
    let mut i = 43;
    i += 1 + hello[i] as usize;
    i += 2 + u16_en(i);
    i += 1 + hello[i] as usize;
    i += 2;
    let mut extensiones = Vec::new();
    while i + 4 <= hello.len() {
        extensiones.push(u16_en(i));
        i += 4 + u16_en(i + 2);
    }
    assert!(extensiones.contains(&5), "{extensiones:?}");
}

fn pair() -> (TcpStream, TcpStream) {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let a = TcpStream::connect(l.local_addr().unwrap()).unwrap();
    let (b, _) = l.accept().unwrap();
    (a, b)
}

fn servidor(resp: Vec<u8>) -> TcpStream {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    thread::spawn(move || {
        if let Ok((mut s, _)) = l.accept() {
            let mut buf = [0u8; 4096];
            let _ = s.read(&mut buf);
            let _ = s.write_all(&resp);
            thread::sleep(Duration::from_millis(100));
        }
    });
    let s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_secs(10))).unwrap();
    s
}

#[test]
fn servidor_que_cierra() {
    let r = TlsStream::connect(servidor(Vec::new()), "localhost", &[b"h2"]);
    assert!(matches!(r, Err(TlsError::Protocol(_)) | Err(TlsError::Io(_))), "{r:?}");
}

#[test]
fn servidor_que_responde_basura() {
    let r = TlsStream::connect(servidor(b"HTTP/1.1 400 Bad Request\r\n\r\n".to_vec()), "localhost", &[]);
    assert!(matches!(r, Err(TlsError::Handshake(_))), "{r:?}");
    // Registro de handshake con longitud declarada enorme y truncado.
    let r = TlsStream::connect(servidor(vec![0x16, 0x03, 0x03, 0xff, 0xff, 0x02, 0x00]), "localhost", &[]);
    assert!(r.is_err());
    // Alerta fatal.
    let r = TlsStream::connect(servidor(vec![0x15, 0x03, 0x03, 0x00, 0x02, 0x02, 0x28]), "localhost", &[]);
    assert!(r.is_err());
}

#[test]
fn tiempo_de_espera_en_handshake() {
    let l = TcpListener::bind("127.0.0.1:0").unwrap();
    let addr = l.local_addr().unwrap();
    let h = thread::spawn(move || {
        let (mut s, _) = l.accept().unwrap();
        // No contesta nunca: lee hasta que el cliente se rinde y cierra.
        s.set_read_timeout(Some(Duration::from_secs(60))).unwrap();
        let mut b = [0u8; 4096];
        while matches!(s.read(&mut b), Ok(n) if n > 0) {}
    });
    let s = TcpStream::connect(addr).unwrap();
    s.set_read_timeout(Some(Duration::from_millis(200))).unwrap();
    let r = TlsStream::connect(s, "localhost", &[]);
    match r {
        Err(TlsError::Io(e)) => assert!(matches!(e.kind(), io::ErrorKind::WouldBlock | io::ErrorKind::TimedOut)),
        other => panic!("{other:?}"),
    }
    h.join().unwrap();
}

#[test]
fn tipos_send() {
    fn es_send<T: Send>() {}
    es_send::<TlsStream<TcpStream>>();
    es_send::<TlsError>();
    fn es_sync<T: Sync>() {}
    es_sync::<TlsError>();
}

// ---- Pruebas contra Internet (se ejecutan a mano con --ignored) ----

fn conectar(host: &str, port: u16, alpn: &[&[u8]]) -> Result<TlsStream<TcpStream>, TlsError> {
    use std::net::ToSocketAddrs;
    let addr = (host, port).to_socket_addrs()?.next().ok_or(TlsError::Protocol("sin direccion"))?;
    let s = TcpStream::connect_timeout(&addr, Duration::from_secs(10))?;
    s.set_read_timeout(Some(Duration::from_secs(15)))?;
    s.set_write_timeout(Some(Duration::from_secs(15)))?;
    TlsStream::connect(s, host, alpn)
}

fn get(t: &mut TlsStream<TcpStream>, host: &str) -> String {
    let req = format!("GET / HTTP/1.1\r\nHost: {host}\r\nUser-Agent: Mozilla/5.0\r\nAccept: */*\r\nConnection: close\r\n\r\n");
    t.write_all(req.as_bytes()).unwrap();
    let mut out = Vec::new();
    let mut buf = [0u8; 8192];
    loop {
        match t.read(&mut buf) {
            Ok(0) => break,
            Ok(n) => {
                out.extend_from_slice(&buf[..n]);
                if out.len() > 4 << 20 {
                    break;
                }
            }
            Err(e) => panic!("lectura: {e} (tras {} bytes)", out.len()),
        }
    }
    String::from_utf8_lossy(&out).into_owned()
}

fn resumen(t: &TlsStream<TcpStream>) {
    let i = t.info();
    eprintln!(
        "  {} {} alpn={:?} revocacion_comprobada={} cadena={}",
        i.version,
        i.cipher_suite,
        i.alpn.as_deref().map(String::from_utf8_lossy),
        i.revocation_checked,
        i.chain.len()
    );
    for c in &i.chain {
        eprintln!("    {} <- {} [{} SAN]", c.subject, c.issuer, c.dns_names.len());
    }
}

#[test]
#[ignore = "red"]
fn tls_internet_example_com() {
    // Algunas redes cortan example.com por SNI (tambien a otros clientes); por eso se
    // prueba ademas example.org, servido por la misma infraestructura.
    let mut ok = 0;
    for host in ["example.com", "example.org"] {
        let mut t = match conectar(host, 443, &[b"http/1.1"]) {
            Ok(t) => t,
            Err(e) => {
                eprintln!("{host}: {e}");
                continue;
            }
        };
        eprintln!("{host}");
        resumen(&t);
        let v = t.info().version;
        assert!(v == TlsVersion::Tls12 || v == TlsVersion::Tls13);
        assert!(!t.info().chain.is_empty());
        let leaf = &t.info().chain[0];
        assert!(leaf.not_before < leaf.not_after);
        assert!(!leaf.serial_hex.is_empty());
        let r = get(&mut t, host);
        assert!(r.starts_with("HTTP/1.1 "), "{}", &r[..r.len().min(200)]);
        eprintln!("  {}", r.lines().next().unwrap_or(""));
        ok += 1;
    }
    assert!(ok > 0);
}

#[test]
#[ignore = "red"]
fn tls_internet_h2_alpn() {
    for host in ["www.google.com", "www.cloudflare.com"] {
        eprintln!("{host}");
        let mut t = conectar(host, 443, &[b"h2", b"http/1.1"]).unwrap();
        resumen(&t);
        assert_eq!(t.info().alpn.as_deref(), Some(&b"h2"[..]));
        assert_eq!(t.info().version, TlsVersion::Tls13);
        // El prefacio HTTP/2 y leer la respuesta del servidor ejercita los mensajes
        // posteriores al apreton de manos de TLS 1.3 (NewSessionTicket).
        t.write_all(b"PRI * HTTP/2.0\r\n\r\nSM\r\n\r\n\x00\x00\x00\x04\x00\x00\x00\x00\x00").unwrap();
        let mut b = [0u8; 9];
        t.read_exact(&mut b).unwrap();
        assert_eq!(b[3], 4, "se esperaba SETTINGS");
        t.shutdown().unwrap();
    }
    // HTTP/1.1 completo con lectura hasta el cierre.
    let mut t = conectar("www.google.com", 443, &[b"http/1.1"]).unwrap();
    assert_eq!(t.info().alpn.as_deref(), Some(&b"http/1.1"[..]));
    let r = get(&mut t, "www.google.com");
    eprintln!("  {} ({} bytes)", r.lines().next().unwrap_or(""), r.len());
    assert!(r.starts_with("HTTP/1.1 "));
}

#[test]
#[ignore = "red"]
fn tls_internet_ip_literal() {
    let t = conectar("1.1.1.1", 443, &[]).unwrap();
    resumen(&t);
}

#[test]
#[ignore = "red"]
fn tls_internet_badssl() {
    type Caso = (&'static str, fn(&TlsError) -> bool);
    let casos: [Caso; 4] = [
        ("expired.badssl.com", |e| matches!(e, TlsError::Expired(Some(_)))),
        ("wrong.host.badssl.com", |e| matches!(e, TlsError::NameMismatch(Some(_)))),
        ("self-signed.badssl.com", |e| matches!(e, TlsError::UntrustedRoot(Some(_)))),
        ("untrusted-root.badssl.com", |e| matches!(e, TlsError::UntrustedRoot(Some(_)))),
    ];
    let mut fallos = Vec::new();
    for (host, ok) in casos {
        match conectar(host, 443, &[]) {
            Ok(_) => fallos.push(format!("{host}: conexion aceptada")),
            Err(e) => {
                eprintln!("{host}: {e} ({e:?})", e = e.to_string());
                if !ok(&e) {
                    fallos.push(format!("{host}: error inesperado {e:?}"));
                }
            }
        }
    }
    // Revocado: debe ser Revoked, o aceptarse con revocation_checked=false si no hay respuesta.
    match conectar("revoked.badssl.com", 443, &[]) {
        Ok(t) => {
            eprintln!("revoked.badssl.com: aceptado, revocation_checked={}", t.info().revocation_checked);
            if t.info().revocation_checked {
                fallos.push("revoked.badssl.com: aceptado con revocacion comprobada".into());
            }
        }
        Err(e) => eprintln!("revoked.badssl.com: {e}"),
    }
    // TLS 1.0 desactivado.
    match conectar("tls-v1-0.badssl.com", 1010, &[]) {
        Ok(_) => fallos.push("tls-v1-0.badssl.com: TLS 1.0 aceptado".into()),
        Err(e) => eprintln!("tls-v1-0.badssl.com:1010: {e}"),
    }
    match conectar("sha256.badssl.com", 443, &[]) {
        Ok(t) => {
            eprintln!("sha256.badssl.com: aceptado");
            resumen(&t);
        }
        Err(e) => {
            eprintln!("sha256.badssl.com: {e} (el certificado de badssl puede estar caducado)")
        }
    }
    assert!(fallos.is_empty(), "{fallos:#?}");
}

#[test]
fn preparar_el_verificador_no_cambia_lo_que_se_acepta() {
    let chain = [PREPARE_CERT.to_vec()];
    let rejected = || matches!(verify_chain(PREPARE_NAME, &chain), Err(TlsError::UntrustedRoot(_)));
    assert!(rejected(), "antes: {:?}", verify_chain(PREPARE_NAME, &chain).err());
    prepare_verifier();
    prepare_verifier();
    assert!(rejected(), "despues: {:?}", verify_chain(PREPARE_NAME, &chain).err());
}

/// El certificado de preparacion no puede llevar a CryptoAPI a la red (ni AIA ni CRL), y las
/// opciones de la llamada no dejan actualizar raices ni guardarlo.
#[test]
fn preparar_el_verificador_no_usa_la_red() {
    assert!(!PREPARE_CERT.windows(4).any(|w| w == b"http" || w == b"ldap"));
    for flag in [ffi::CERT_CHAIN_REVOCATION_CHECK_CACHE_ONLY, ffi::CERT_CHAIN_DISABLE_AUTH_ROOT_AUTO_UPDATE, ffi::CERT_CHAIN_DISABLE_AIA] {
        assert_eq!(PREPARE_FLAGS & flag, flag);
    }
    assert_eq!(PREPARE_FLAGS & ffi::CERT_CHAIN_CACHE_END_CERT, 0);
}
