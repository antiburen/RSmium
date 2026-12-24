# rsm-capture

The browser side of camera and microphone: the device provider (the system one, and a fake one for tests), the
per-site identifiers and what each document may see of the list.

Without permission a document sees, for each class that is present, one entry with no name and no identifiers,
as Chrome does (the audio output included). Permission for the microphone shows audio inputs and outputs;
permission for the camera shows cameras; in both cases only if the document's permissions policy allows that
class. `deviceId` and `groupId` are a keyed hash of the system identifier and the site's origin: two sites, or
two profiles, never see the same value, and system identifiers never leave the browser.

## Allowed dependencies
`rsm-protocol`, `rsm-sys`.

## Public interface
`Provider`, `system`, `Device`, `IdKey`, `view`; `fake` with the `pruebas` feature.

## Security invariants
- Names and identifiers are only produced for a class the caller says is granted and allowed.
- Enumerating never opens or activates a device.
- Lists are bounded (`rsm_protocol::capture::MAX_DEVICES`) and names are cut to `MAX_LABEL` bytes.

## How to test
`cargo test -p rsm-capture` (with the fake provider; the real enumeration is not run by any test).
