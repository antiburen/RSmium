# rsm-capture

The browser side of camera and microphone: the broker of the capture process (`rsm-captureproc`), which is asked
for the device list and to open and close microphone streams without waiting on the caller's thread, the per-site
identifiers and what each document may see of the list.

Without permission a document sees, for each class that is present, one entry with no name and no identifiers,
as Chrome does (the audio output included). Permission for the microphone shows audio inputs and outputs;
permission for the camera shows cameras; in both cases only if the document's permissions policy allows that
class. `deviceId` and `groupId` are a keyed hash of the system identifier and the site's origin: two sites, or
two profiles, never see the same value, and system identifiers never leave the browser.

## Allowed dependencies
`rsm-media`, `rsm-protocol`, `rsm-sys`.

## Public interface
`broker` (`Broker`, `Source`, `Reading`, `StreamEvent`, `Deadlines`; a brake, other deadlines and a second view of
the rings with the `pruebas` feature), `listing` (`Listing`: what is known of the list, who is waiting for it and who
is told of `devicechange`), `sessions` (`Sessions`, `Act`: the `getUserMedia` requests of each document, from the
question to the closed stream), `Device`, `IdKey`, `view`, `choose`, `CaptureError`.

## Security invariants
- Names and identifiers are only produced for a class the caller says is granted and allowed.
- Drivers are only touched by the capture process: one that crashes or hangs costs that process, which is killed.
- Creating the process never happens on the caller's thread. Its start is judged by its CPU time, not by the clock;
  the deadline for the list starts when it greets.
- Closing a stream does not depend on the capture process: with no stream left it is killed, and if others remain
  and it does not confirm the close in time, it is killed too.
- Nothing is opened before the request was granted and the caller says the indicator is visible.
- Requests of a document share one question; a revoked, forgotten or stopped one leaves no stream open.
- One read at a time and one launch at a time; after a failure no other process is launched for a while, twice as long
  after each one in a row, unless the devices changed.
- Lists are bounded (`rsm_protocol::capture::MAX_DEVICES`) and names are cut to `MAX_LABEL` bytes.

## How to test
`cargo test -p rsm-capture` (launches the sandboxed process with its made-up list; no test reads real devices).
