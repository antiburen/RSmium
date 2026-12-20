# rsm-html

HTML parser and serializer (WHATWG): tokenizer, tree construction and fragments. The
encodings come from `rsm-encoding` (re-exported as `rsm_html::encoding`).

## Allowed dependencies
`rsm-dom`, `rsm-encoding`.

## Public interface
- Incremental `Parser` (bytes or text in chunks; it stops at each `<script>` for `document.write`).
- `parse_document`, `parse_bytes`, `parse_fragment`.
- `serialize`, `serialize_outer`, `Encoding`, `encoding` (re-exported from `rsm-encoding`).
- `ParserOptions::detection`: content-based detection when there is no BOM, header or `<meta>`.

## Security invariants
- The result does not depend on how the data is chunked when it arrives.
- Depth and active formatting elements are bounded (`MAX_DEPTH`, `MAX_ACTIVE_FORMATTING`).

## How to test
`cargo test -p rsm-html`. With `RSM_HTML5LIB_DIR` it runs html5lib-tests (`tests/html5lib.rs`, the
`html5lib` suite of `cargo x suites`). Smoke: `-p rsm-html --test api`.

## Key files
`src/tokenizer.rs`, `src/tree_builder.rs`, `src/parser.rs`, `src/serialize.rs`.
Generated: `src/entities_data.rs`.
