# rsm-webapi-devices

Devices of the machine for scripts, only in windows: `navigator.geolocation` (`Geolocation`,
`GeolocationPosition`, `GeolocationCoordinates`, `GeolocationPositionError`), game pads
(`navigator.getGamepads`, `Gamepad`, `GamepadButton`, `GamepadEvent`, `GamepadHapticActuator`) and, in secure
contexts, motion and orientation (`DeviceMotionEvent`, `DeviceOrientationEvent` and the `Sensor` family). Each
JavaScript API (`geolocation.js`, `gamepad.js`, `sensors.js`) is installed on first use. The page only says what it wants (`Host::device_send`); the
browser checks secure context, the document, `Permissions-Policy`, visibility and the permission, it is the
only one that talks to Windows, and it answers with `DeviceEvent`.

## Allowed dependencies
`rsm-js`, `rsm-webapi-host`, `rsm-webapi-core`.

## Public interface
None for embedders: whatever is marked `#[doc(hidden)]` is internal to rsm-webapi.

## Security invariants
- Nothing here grants anything: a request is a few numbers, and the answer only comes from the browser.
- Only events created here are marked trusted: the script cannot mark one of the page.
- Before the permission the page only knows that the API exists.
- Requests per document are limited, and the inbox is bounded.
- A document with requests in flight does not enter the back/forward cache.

## How to test
`cargo test -p rsm-webapi --test devices --test sensors`, `cargo test -p rsm-devices` and, with real
processes and fake providers, `cargo test -p rsmium --features pruebas --test geolocation --test gamepad
--test sensors`. No test ever asks the system for the real location, pads or sensors.
