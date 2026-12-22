# rsm-media

The parts of media playback that do not need the system: the `HTMLMediaElement` state machine,
`TimeRanges`, format types and detection, fragmented MP4 (MSE), YUV to BGRA, scaling, audio
mixing, the shared-memory format and in-house WebM (`webm`), Ogg (`ogg`) and MP3 (`mp3`: frames and gapless trimming) demuxers.

## Allowed dependencies
None. The Windows codecs live in `rsm-sys`; the in-house ones in `rsm-codecs` (which depends on this crate only in
tests, never the other way round).

## Public interface
`element`, `ranges`, `mime` (`canPlayType`), `fmp4`, `yuv`, `scale`, `shared`, `audio`, `webm`, `ogg`, `mp3`.

## Security invariants
- `element` is pure: no DOM, no processes, no clock of its own.
- Whatever comes from the media process and from pages (MSE, `decodeAudioData`) is hostile: MP4 boxes, EBML elements
  and Ogg pages (with their CRC) are validated, sizes are bounded.
- Video frames are read from read-only sections.

## How to test
`cargo test -p rsm-media`; end to end in `rsmium --test media`. Not part of the smoke level.

## Key files
`src/element.rs`, `src/fmp4.rs`, `src/shared.rs`, `src/mime.rs`, `src/yuv.rs`.
