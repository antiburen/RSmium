# rsm-media

The parts of media playback that do not need the system: the `HTMLMediaElement` state machine,
`TimeRanges`, format types and detection, fragmented MP4 (MSE), YUV to BGRA, scaling, audio
mixing, the shared-memory format and an in-house WebM demuxer (`webm`).

## Allowed dependencies
None. The Windows codecs live in `rsm-sys`; the in-house ones in `rsm-codecs` (which depends on this crate only in
tests, never the other way round).

## Public interface
`element`, `ranges`, `mime` (`canPlayType`), `fmp4`, `yuv`, `scale`, `shared`, `audio`, `webm`.

## Security invariants
- `element` is pure: no DOM, no processes, no clock of its own.
- Whatever comes from the media process and from pages (MSE) is hostile: MP4 boxes, EBML elements and sizes are validated.
- Video frames are read from read-only sections.

## How to test
`cargo test -p rsm-media`; end to end in `rsmium --test media`. Not part of the smoke level.

## Key files
`src/element.rs`, `src/fmp4.rs`, `src/shared.rs`, `src/mime.rs`, `src/yuv.rs`.
