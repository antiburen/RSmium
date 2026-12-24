# rsm-captureproc

The capture process: the only one that talks to camera and microphone drivers, so that a driver that crashes or
takes seconds to answer cannot take the browser with it. It runs sandboxed, apart from the media process (which
handles hostile bytes and must not have a microphone within reach). It knows nothing about origins or pages.

It lists devices without opening any, and writes each open stream into the shared ring the browser gives it (one
thread per stream, which is joined before the close is confirmed). Capturing from real devices is not written, and
listing them from inside this sandbox has not been checked, so the browser does not offer capture outside test mode,
where the process uses a made-up list and a 440 Hz tone (the `pruebas` feature).

## Allowed dependencies
`rsm-media`, `rsm-protocol`, `rsm-sys`.

## Public interface
`child_entry`.

## Security invariants
- Nothing is read before the process has checked its own sandbox.
- Which source it uses is fixed when it is launched; without one it exits.
- It writes only into memory the browser handed it, and nothing after confirming that a stream is closed.
- A message that does not decode ends the process.

## How to test
`cargo test -p rsm-capture` (launches the process with the test source).
