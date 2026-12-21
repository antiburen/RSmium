# RSmium

**A web browser written from scratch in Rust — with zero third-party crates.**

An experiment: can AI agents build a Chromium-like browser in Rust? A human directs and decides; AI agents
write the code; every change has to pass the tests and an independent security review.

<p align="center">
  <img src="docs/escaparate/demo.webp" width="960" alt="RSmium opening Wikipedia, then TodoMVC (React), adding and completing tasks">
</p>

HTML parser, CSS engine, layout, JavaScript engine, WebAssembly, HTTP/2, image and font decoding, WebGL and
the browser UI: every line is in this repository. `Cargo.lock` lists 50 packages and all of them are crates of
this workspace — nothing from crates.io.

*[Leer en español](README.es.md)*

> **Status: early development.** RSmium renders real websites and runs their scripts, but it is not ready
> for daily use and has not had a security audit. Windows 11 only.

| | |
|---|---|
| ![Wikipedia in RSmium](docs/escaparate/wikipedia.png) | ![YouTube playing in RSmium](docs/escaparate/youtube.webp) |
| Wikipedia | YouTube (video through our media process) |
| ![three.js WebGL demo in RSmium](docs/escaparate/webgl-threejs.webp) | ![Hacker News on the day of Rust 1.0](docs/escaparate/hacker-news.png) |
| three.js on WebGL (GLSL → HLSL, Direct3D 11) | Hacker News, the day Rust 1.0 shipped |

## Written from scratch

About 300,000 lines of Rust in 50 crates. Among them:

- **HTML:** tokenizer, tree builder, fragments and serialization; all 40 encodings of the Encoding Standard.
- **CSS:** parser, Selectors Level 4, cascade with layers, computed values, invalidation, CSSOM, animations
  and transitions.
- **Layout:** block, inline, floats, positioning, flexbox, grid, tables and multi-column; incremental, with
  hit testing.
- **JavaScript:** ES2023 parser, bytecode compiler, VM and garbage collector, RegExp, `Intl`, ES modules and
  workers. Over 40,000 test262 tests pass.
- **WebAssembly:** decoder, validator and interpreter (SIMD, exceptions, tail calls, GC types, memory64); passes
  the core specification test suite.
- **Web APIs:** DOM and Shadow DOM, custom elements, fetch and XHR, WebSocket, IndexedDB, Cache Storage,
  WebCrypto, Canvas 2D, WebGL 1 and 2, Media Source Extensions.
- **Networking:** HTTP/1.1 and HTTP/2, cookies, cache, HSTS, CORS, Content Security Policy.
- **Images and text:** PNG/APNG, JPEG, GIF, WebP, BMP, ICO; OpenType (TrueType, CFF, variable and color fonts,
  WOFF/WOFF2), shaping, bidi and glyph rasterization.
- **Compression:** inflate, gzip, zlib and brotli.
- **Graphics:** display lists and a parallel tiled software rasterizer; a GPU process that composes windows
  with DirectComposition and runs WebGL on Direct3D 11.
- **Media:** our own VP9 and Opus decoders (in progress for WebM); H.264/AAC through Windows Media Foundation.
- **Browser:** tabs, omnibox, profiles, incognito, downloads, password manager, back-forward cache.

### What comes from the operating system

On purpose, RSmium does not implement its own cryptography: TLS and certificate validation go through
Schannel, hashes and randomness through CNG. Audio and video codecs other than our own come from Media
Foundation, and shaders are compiled with the system's `d3dcompiler_47.dll`. All of it is reached through
hand-written FFI declarations.

### Architecture

Like Chromium, but without its code: one sandboxed renderer process per site, a GPU process, a media process
and a privileged broker that validates every IPC message as hostile. `unsafe` is only allowed in one crate
(`rsm-sys`), behind safe APIs. See [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md).

## How it's built

RSmium is written by AI coding agents, directed by one person. That is the experiment, not a footnote:
how far a browser built this way can get, and whether it can stay correct and safe as it grows.

- **The human** sets the goals and the architecture, writes the rules ([docs/RULES.md](docs/RULES.md)),
  reviews the results and decides what gets merged.
- **The agents** write the code, the tests and the documentation, several at a time, each in its own crates.
- **Every change** has to pass the test suites (unit tests, external suites such as test262, WPT and the
  WebAssembly spec tests, and end-to-end tests of the real browser) and an independent security review
  by a separate agent that did not write it. The rules are enforced by tools, not by trust: `cargo x comprobar`
  checks layering between crates, `unsafe` confined to one crate, line budgets and formatting.

Nothing here is copied from Chromium or any other browser: the agents work from the specifications.

## Measurements

Same machine (Intel Core i5-12600KF, 16 threads; NVIDIA RTX 2060; Windows 11), same pages, fresh profiles,
7 runs each; median with min–max. Chrome 159.0.8154.108 runs **headless** (`--headless=new`) with a temporary
profile, so it has no window or toolbar to draw, while RSmium runs with its full window.

| | RSmium | Chrome 159 |
|---|---|---|
| Memory after loading a Wikipedia article (all processes, private bytes) | **144 MB** (144–145) | 451 MB (396–455); 379 MB (371–437) with background networking and component updates off |
| Memory after loading Hacker News | **89 MB** (88–92) | 358 MB (294–411); 330 MB (311–379) with background networking and component updates off |
| Processes for one tab | 3 | 11–23 |
| Download size | **17 MB** single `.exe` | 533 MB install folder (304 MB `chrome.dll`) |
| Start to first page loaded (local page, machine mostly idle) | 289 ms (208–460) | 332 ms (298–1443) |
| JavaScript, own micro-benchmarks (geometric mean) | 3.9× slower than Chrome `--jitless` · 12× slower than Chrome | — |
| WebAssembly, own micro-benchmarks (geometric mean) | 15× slower than Chrome (interpreter vs. compiler) | not available with `--jitless` |

Honest notes:

- RSmium has no JIT yet: JavaScript and WebAssembly are interpreted. Optimizing the interpreter comes first.
- A fresh Chrome profile does background work on first start (component updates and similar). With that
  turned off, Chrome still used 379 MB for the same Wikipedia article.
- Start-up time is very sensitive to machine load: with the CPU busy, RSmium's median rose to 1.2 s while
  Chrome stayed around 0.36 s. This is being investigated.
- Chrome uses its own codecs, ICU and ANGLE inside `chrome.dll`; RSmium uses the ones in Windows. The size
  comparison is about what you download, not about doing the same work with less code.

## Website compatibility

Tested with a fresh profile, signed out, on 2026-12-21.

| Site | Status | Notes |
|---|---|---|
| Wikipedia | ✅ | |
| Hacker News | ✅ | |
| GitHub (repository page) | ✅ | |
| MDN | ✅ | |
| docs.rs | ✅ | |
| crates.io | ✅ | |
| rust-lang.org | ✅ | |
| Stack Overflow | ✅ | Passes the Cloudflare check |
| Reddit | ✅ | |
| YouTube | ✅ | Video plays |
| Twitch | ✅ | Live stream shows |
| Amazon | ✅ | |
| DuckDuckGo | ✅ | |
| The Guardian | ✅ | |
| OpenStreetMap | ✅ | Map tiles render |
| TodoMVC (React) | ✅ | |
| three.js examples | ✅ | WebGL |
| BBC News | ✅ | |
| X / Twitter | ✅ | Logged-out profile pages (X then asks you to sign in to see the full profile) |
| Acid2 | ✅ | Matches the reference image; the site has no working HTTPS, so the HTTPS-First warning comes first, as in Chrome |
| Squoosh | ✅ | Compresses the sample image; its codecs are WebAssembly, interpreted for now, so MozJPEG takes about 6 s |
| WebGL Aquarium | ⚠️ | Renders correctly, but at 4–9 fps |
| Lichess | ⚠️ | Pages render; live games don't connect (WebSocket blocked by a CSP bug) |
| Google Search | ❌ | Bot check (reCAPTCHA) |
| The New York Times | ❌ | Bot check (DataDome slider captcha) |

Found a site that breaks? Please [open an issue](https://github.com/antiburen/RSmium/issues) with the URL and a
screenshot.

## Download

Prebuilt Windows builds will be published on the [Releases](https://github.com/antiburen/RSmium/releases) page.
Until then, build from source.

## Building

You need Windows 11, stable Rust (edition 2024) and the Visual Studio Build Tools.

```
cargo run --release -p rsmium
```

`cargo test --workspace` runs the tests; `cargo x` lists the project tools (checks, test levels and the
external suites).

The architecture and the project rules are documented in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and
[docs/RULES.md](docs/RULES.md). What works and what doesn't, area by area, is in
[docs/STATUS.md](docs/STATUS.md). Code comments are mostly in Spanish. The browser's interface is in English
and Spanish, chosen from the Windows display language (or with `--lang=en|es`).

## Goals

- **Privacy and security by default:** no telemetry, site-isolated sandboxed renderers, third-party cookies
  blocked, HTTPS first.
- **Measured memory use,** with explicit budgets checked in CI.
- **Everything above the operating system written here.**

## License

Copyright (C) 2026 antiburen

RSmium is free software under the [GNU General Public License, version 3](LICENSE) (`GPL-3.0-only`).
It comes with no warranty. Any third-party data it includes keeps its own license, stated next to it and
listed in [docs/RULES.md](docs/RULES.md).

RSmium has a single human maintainer. Issues, bug reports about websites that do not render correctly, and
architectural feedback are very welcome. Pull requests are not being accepted yet.
