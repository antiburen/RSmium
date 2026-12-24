# rsm-capture

The browser side of camera and microphone: the broker of the capture process (`rsm-captureproc`), which is asked
for the device list without waiting on the caller's thread, the per-site identifiers and what each document may
see of the list.

Without permission a document sees, for each class that is present, one entry with no name and no identifiers,
as Chrome does (the audio output included). Permission for the microphone shows audio inputs and outputs;
permission for the camera shows cameras; in both cases only if the document's permissions policy allows that
class. `deviceId` and `groupId` are a keyed hash of the system identifier and the site's origin: two sites, or
two profiles, never see the same value, and system identifiers never leave the browser.

## Allowed dependencies
`rsm-protocol`, `rsm-sys`.

## Public interface
`broker` (`Broker`, `Source`, `Reading`), `listing` (`Listing`: what is known of the list, who is waiting for it and
who is told of `devicechange`), `Device`, `IdKey`, `view`.

## Security invariants
- Names and identifiers are only produced for a class the caller says is granted and allowed.
- Drivers are only touched by the capture process: one that crashes or hangs costs that process, which is killed.
- One read at a time; a process that fails is not relaunched for a few seconds.
- Lists are bounded (`rsm_protocol::capture::MAX_DEVICES`) and names are cut to `MAX_LABEL` bytes.

## How to test
`cargo test -p rsm-capture` (launches the sandboxed process with its made-up list; no test reads real devices).
