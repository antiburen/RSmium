# rsm-webapi-credentials

Passkeys (WebAuthn) for scripts, shaped as in Chrome: `navigator.credentials` (`create`, `get`, `store`,
`preventSilentAccess`), `PublicKeyCredential` with its static queries and JSON helpers, and the two
authenticator responses. The interfaces exist only in secure windows of an embedder that offers passkeys
(`Host::passkeys`). The page only says the challenge and the options (`Host::credentials_send`); the browser
builds `clientDataJSON`, decides who may ask and talks to the authenticator (`rsm_host::host::passkeys`), and
answers with `Window::credentials_event`.

Not supported: password and federated credentials, conditional mediation, the `signal*` methods and every
extension except `credProps`. In the initial `about:blank` document of a frame, requests are rejected.

## Allowed dependencies
`rsm-codec`, `rsm-js`, `rsm-webapi-host`, `rsm-webapi-core`.

## Public interface
`register` (the core calls it through its hooks, `areas.rs`), `receive` (the browser's answer) and `cose`
(the public key of a new credential as SubjectPublicKeyInfo).

## Security invariants
- Nothing here decides who may use a credential: origin, relying party id, permissions policy, focus and user
  gestures are checked by the browser, which does not trust this process.
- Sizes are bounded before anything is sent: challenge, user handle, credential lists and their ids, names.
- The authenticator data comes from an external device: the CBOR/COSE reader (`cose.rs`) only goes as deep as a
  public key needs, with limits on depth and entries, no indefinite lengths and no panics.

## How to test
`cargo test -p rsm-webapi-credentials` (COSE, including random input), `cargo test -p rsm-webapi --test
credentials` (the API with a fake browser) and `cargo test -p rsmium --test passkeys` (real processes with the
fake authenticator of the test mode; no system dialog is ever opened).
