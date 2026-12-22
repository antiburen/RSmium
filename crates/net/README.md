# rsm-net

The browser's networking: HTTP/1.1 and HTTP/2 over TLS, cookies, cache, HSTS, CORS, WebSocket and the
privacy policy.

## Allowed dependencies
`rsm-sys` (TLS sockets), `rsm-codec` (decompression), `rsm-url`.

## Public interface
- `Client` (with `Config` and `Proxy`), `Request`, `Client::fetch` and the `Event`s of each `Fetch`.
- `cookies`, `cache`, `hsts`, `headers`, `ClearFilter` (clearing data).
- `ws`: WebSocket client (`WebSocket`, `WsController`).

## Security invariants
- It only makes the requests the embedder asks for; HTTPS first, HSTS, mixed content blocked.
- Third-party cookies blocked; local network protection based on the resolved IP, not on the name.
- Certificate validation is never disabled. Responses and frames are hostile: limits on
  headers, bodies, HTTP/2 windows and WebSocket messages.

## How to test
`cargo test -p rsm-net`. The tests use servers on 127.0.0.1 (`tests/local.rs`); `tests/internet.rs`
goes out to the network. Smoke: `-p rsm-net --test local`.

## Key files
`src/fetch.rs`, `src/h1.rs`, `src/h2/`, `src/cookies.rs`, `src/cache.rs`, `src/policy.rs`, `src/ws.rs`,
`src/wsframe.rs`.
