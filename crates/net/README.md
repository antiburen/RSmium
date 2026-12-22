# rsm-net

The browser's networking: HTTP/1.1 and HTTP/2 over TLS, cookies, cache, HSTS, CORS, WebSocket and the
privacy policy.

## Allowed dependencies
`rsm-sys` (Schannel TLS and the Windows certificate chain), `rsm-codec` (decompression), `rsm-url`, `rsm-tls` (our
own TLS 1.3 client, behind `Config::own_tls13`, off by default).

## Public interface
- `Client` (with `Config` and `Proxy`), `Request`, `Client::fetch` and the `Event`s of each `Fetch`.
- `cookies`, `cache`, `hsts`, `headers`, `ClearFilter` (clearing data).
- `ws`: WebSocket client (`WebSocket`, `WsController`).

## Security invariants
- It only makes the requests the embedder asks for; HTTPS first, HSTS, mixed content blocked.
- Third-party cookies blocked; local network protection based on the resolved IP, not on the name.
- `Config::own_tls13` (experimental, off): TLS 1.3 with `rsm-tls`, certificates checked with the Windows chain plus
  Chrome's leaf checks; falls back to Schannel only when the server speaks TLS 1.2 (`Tls12Only`: a TLS 1.2 ServerHello
  without a HelloRetryRequest before; or `VersionRefused`: an unencrypted `protocol_version` alert to the first
  ClientHello), never after a certificate error, a downgrade sentinel or that alert later.
- Certificate validation is never disabled. Responses and frames are hostile: limits on
  headers, bodies, HTTP/2 windows and WebSocket messages.

## How to test
`cargo test -p rsm-net`. The tests use servers on 127.0.0.1 (`tests/local.rs`); `tests/internet.rs`
goes out to the network. `tests/tls_propio.rs` and `tests/tls_propio_windows.rs` run our own TLS against the hostile
test server of `rsm-tls` on 127.0.0.1. Smoke: `-p rsm-net --test local`.

## Key files
`src/fetch.rs`, `src/tls.rs`, `src/h1.rs`, `src/h2/`, `src/cookies.rs`, `src/cache.rs`, `src/policy.rs`, `src/ws.rs`,
`src/wsframe.rs`.
