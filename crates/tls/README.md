# rsm-tls

Our own TLS 1.3 client (RFC 8446) in safe Rust, on top of the primitives of `rsm_crypto::prim` and the certificates of
`rsm_crypto::x509`. It will replace Schannel in `rsm-net` (phase 3, behind a switch, with Schannel as the fallback for servers
that only speak TLS 1.2). It does not do I/O by itself: `Client` takes bytes and leaves bytes to send; `TlsStream` joins it
to a blocking transport.

## Allowed dependencies
`rsm-crypto`. `rsm-sys` only in tests and with the `pruebas` feature (ECDSA signing and P-256 keys for the test server,
which `rsm-net` uses in its tests; never in the binary).

## Public interface
- `Client`: the connection without I/O (`new`, `receive`, `take_output`, `read`, `write`, `close`, `info`).
- `ClientConfig`: ALPN, `CertVerifier`, cipher suites, groups, middlebox compatibility mode, fixed time for tests.
- `TlsStream<S: Read + Write>`: handshake in `connect`, `Read`/`Write`, `shutdown` (`close_notify`), `info`.
- `CertVerifier` / `VerifiedChain`: who validates the server chain; `check_leaf`: Chrome's checks on the leaf, the same
  for every verifier.
- `Error` (`Tls12Only` and `VersionRefused` apart from `Downgrade` and every other error, so the caller can fall back
  only in those two cases), `Alert`, `CertError`,
  `CipherSuite`, `NamedGroup`, `ConnectionInfo`, and the limits (`MAX_MESSAGE`, `MAX_HANDSHAKE`, `MAX_CHAIN`, ...).

## Security invariants
- `#![forbid(unsafe_code)]`. Only TLS 1.3 with full (EC)DHE (X25519, P-256, P-384): no 0-RTT, no resumption yet (tickets
  are read and dropped), no PKCS #1 v1.5 signatures, no compression, no renegotiation.
- Certificate validation cannot be disabled: there is no verifier that accepts everything outside the tests.
- What the server answers is checked against what was offered, read back from the ClientHello that was sent: version,
  session id echo, suite, group, signature scheme (tied to the key and its curve), ALPN and every extension (duplicates,
  unoffered or out of place ones are rejected). One HelloRetryRequest at most, and it has to change something usable.
  The downgrade sentinel gives `Error::Downgrade`, which is never retried with another implementation.
- The server is hostile: records up to 2^14 + 256 bytes, plaintext up to 2^14; a handshake message up to 128 KiB and 256 KiB
  in total; 16 certificates; one CCS, only during the handshake; no message across a key change; 32 empty records in a row;
  32 post-handshake messages (tickets, KeyUpdate) without application data in between; a HelloRetryRequest cookie up to
  16 KiB, and plaintext records split at 2^14; TLSInnerPlaintext up to 2^14 + 1. A `close_notify` during the handshake
  is a cut, and nothing received after a `close_notify` is buffered. No panics on any input.
- A TCP close without `close_notify` after the handshake and between records ends the data (`Ok(0)`, as Chrome and
  Schannel do; `TlsStream::closed_without_notify` tells it); in the middle of a record it is an error.
- Finished is compared in constant time; secrets and IVs are wiped on drop; the record sequence number never wraps, and the
  write key is renewed with KeyUpdate before 2^24 records.
- A read timeout (`TimedOut`/`WouldBlock`) does not break the connection: what was read stays buffered.

## How to test
`cargo test -p rsm-tls`: the full RFC 8448 traces (sections 3, 5 and 7) byte for byte (each record the client writes is
identical to the trace), parsers, deterministic mutations, and a test server on 127.0.0.1 only (`src/server.rs`, test
build only) that misbehaves on purpose.

## Key files
- `src/client.rs`: state machine; `src/hello.rs`: ClientHello and ServerHello; `src/record.rs`: records and protection;
  `src/schedule.rs`: key schedule and transcript; `src/stream.rs`: blocking transport; `src/verify.rs`: verifier interface.
- `src/rfc8448.rs`: trace data from RFC 8448 (IETF Trust); `src/tests.rs`, `src/server.rs`, `src/server_tests.rs`: tests.
