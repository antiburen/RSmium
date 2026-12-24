# rsm-webapi-capture

Camera and microphone for scripts, shaped as in Chrome: `navigator.mediaDevices` with `enumerateDevices()` and
`devicechange`, `MediaDeviceInfo` and `InputDeviceInfo`. It exists only in secure documents of an embedder that
offers capture (`Host::capture`). The page only asks (`Host::capture_send`); the browser decides what each
document may see (permissions policy and what the user granted to the site) and answers with
`Window::capture_event`. Nothing is filtered here: what arrives is what the page gets.

Not supported yet: `getUserMedia`, `getSupportedConstraints`, `getDisplayMedia` and streams.
`InputDeviceInfo.getCapabilities()` only says `deviceId` and `groupId` of an exposed device.

## Allowed dependencies
`rsm-js`, `rsm-webapi-host`, `rsm-webapi-core`.

## Public interface
`register` (the core calls it through its hooks, `areas.rs`), `receive` (the browser's answer).

## Security invariants
- This process is not trusted with device names or identifiers it may not show: the browser never sends them.
- A bounded number of requests can wait at once.

## How to test
`cargo test -p rsm-webapi --test media_devices` (the API with a fake browser), `cargo test -p rsm-capture` (what
each document may see) and `cargo test -p rsmium --test capture` (real processes with fake devices; no real
camera or microphone is ever touched).
