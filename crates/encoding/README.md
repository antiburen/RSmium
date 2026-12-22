# rsm-encoding

Encoding Standard (WHATWG): labels, decoders and encoders for all of its encodings
(UTF-8, UTF-16, the single-byte ones, gbk, gb18030, Big5, EUC-JP, ISO-2022-JP, Shift_JIS, EUC-KR,
`replacement` and `x-user-defined`) and whatever decides the encoding of an HTML document: BOM,
`<meta>` prescan and content-based detection.

## Allowed dependencies
None. `#![forbid(unsafe_code)]`.

## Public interface
- `Encoding`: `for_label` ("get an encoding", trims ASCII whitespace only), `name`, `output_encoding`.
- `Decoder`: chunked; `replacement` or `fatal` mode; `Bom::{Keep, Strip, Sniff}`. `decode_bytes`
  ("decode", the BOM wins) and `decode_without_bom`.
- `Encoder`: `fatal` mode (`encode`), `html` (`encode_html`, `&#NNNN;`) and in parts
  (`encode_parts`, the "encode or fail" used by URLs). One-shot `encode` and `encode_or_fail`.
- `sniff_bom`, `prescan` (HTML) and `detect` with `Detection` (in-house heuristic, like Chrome's:
  UTF-8 only if allowed).
- `encoder_table_bytes`: memory used by the reverse tables built so far.

## Security invariants
- All input is hostile: no panics, linear time and memory bounded by the input.
- The decoding result does not depend on how the input is chunked.

## Data
`data/indices.bin` (134 KB, in the executable and shared between processes) and `src/tables.rs` are generated
from the standard's files with `cargo x codificaciones <carpeta>`; `--comprobar` verifies that
they match. License and provenance: `data/AVISO.txt`. For encoding, each index builds, the
first time it is used, a reverse table of its literals (2 bytes per literal, 12 to 37 KB per index: 128 KB if
all of them are used, measured in `index::tests::reverse_tables_memory`).

## How to test
`cargo test -p rsm-encoding`. With `RSM_ENCODING_INDICES_DIR` (the folder with the `index-*.txt` files)
`tests/indices.rs` compares every pointer and every code point with the standard's indexes.
The `encoding` WPT run through the engine harness (`wpt-engine encoding`).

## Key files
`src/decode.rs`, `src/encode.rs`, `src/index.rs`, `src/detect.rs`, `src/prescan.rs`.
Generated: `src/tables.rs`, `data/indices.bin`.
