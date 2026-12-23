# rsm-url

URL Standard (WHATWG), origins, sites (eTLD+1 with the Public Suffix List), IDNA (UTS #46) and
percent-encoding.

## Allowed dependencies
None.

## Public interface
- `Url`: parsing with every state, URL interface setters, relative resolution, serialization.
- `Host`, `Origin`, `Site`, `psl` (`registrable_domain` and `is_public_suffix` with the whole list, as Chrome's sites
  and cookies; `is_icann_suffix` with the ICANN section only, as Chrome's certificate wildcards).
- `UrlSearchParams`, `form_urlencoded`, `percent`, `data` (`data:` URLs and base64).
- `ua`: user agent and Chrome version announced by the network stack and `navigator` (a single source).

## Security invariants
- Input is hostile: no recursion and no allocations dictated by the input.
- Origin and site are the basis of the cookie policy, site isolation and CORS:
  any change to `origin.rs` or `psl.rs` needs a regression test.

## How to test
`cargo test -p rsm-url`. With `RSM_WPT_URL_DIR` (WPT URL data) `urltestdata` and the setters
are run as well. Not part of the smoke level.

## Key files
`src/parser.rs`, `src/url.rs`, `src/host.rs`, `src/origin.rs`, `src/psl.rs`. Generated tables:
`src/idna/tables.rs` (by `tools/gen_tables.py`) and `data/public_suffix_list.txt` (third-party data, also by
`tools/gen_tables.py`; rules of the PRIVATE section end in ` p`).
