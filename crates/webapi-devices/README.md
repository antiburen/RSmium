# rsm-webapi-devices

Devices of the machine for scripts, only in windows: `navigator.geolocation` (`Geolocation`,
`GeolocationPosition`, `GeolocationCoordinates`, `GeolocationPositionError`) and game pads
(`navigator.getGamepads`, `Gamepad`, `GamepadButton`, `GamepadEvent`, `GamepadHapticActuator`). Each JavaScript
API (`geolocation.js`, `gamepad.js`) is installed on first use. The page only says what it wants (`Host::device_send`); the
browser checks secure context, the document, `Permissions-Policy`, visibility and the permission, it is the
only one that talks to Windows, and it answers with `DeviceEvent`.

## Allowed dependencies
`rsm-js`, `rsm-webapi-host`, `rsm-webapi-core`.

## Public interface
None for embedders: whatever is marked `#[doc(hidden)]` is internal to rsm-webapi.

## Security invariants
- Nothing here grants anything: a request is a number and two flags, and the answer only comes from the
  browser.
- Before the permission the page only knows that the API exists.
- Requests per document are limited, and the inbox is bounded.
- A document with requests in flight does not enter the back/forward cache.

## How to test
`cargo test -p rsm-webapi --test devices`, `cargo test -p rsm-devices` and, with real processes and a
fake location provider, `cargo test -p rsmium --features pruebas --test geolocation`. No test ever asks
the system for the real location.
