# RSmium

A web browser written from scratch in Rust: its own HTML/CSS engine, JavaScript engine, networking stack and
user interface, with no third-party crates. Chromium serves as a reference for architecture and user
experience, not as a code base.

*[Leer en español](README.es.md)*

**Status: early development. RSmium renders real websites and runs their scripts, but it is not ready for
daily use and has not had a security audit.**

## Goals

- **Privacy and security by default:** no telemetry, site-isolated renderer processes in a sandbox, and
  third-party cookies blocked by default.
- **Measured memory use,** with explicit budgets.
- **Operating system APIs for cryptography and certificate validation;** the rest is written in this
  repository.

These are design goals. [docs/STATUS.md](docs/STATUS.md) describes what already works (the per-area files it links
to are in Spanish).

## What is in the tree

Around 50 crates in a single Cargo workspace. Among them:

- **Parsing and layout:** HTML parser, DOM, CSS cascade and layout (block, inline, flex, grid, tables), and text
  shaping.
- **Scripting:** a JavaScript engine (ES2023, bytecode VM, own garbage collector) with ES modules and workers, and Web APIs such as fetch, IndexedDB,
  WebCrypto, Cache Storage, BroadcastChannel and Web Locks.
- **WebAssembly:** an interpreter that passes the core specification test suite.
- **Graphics:** Canvas 2D, and WebGL on the GPU process.
- **Media:** audio and video through Media Foundation in a separate media process, MSE, and our own VP9 decoder.
- **Processes and security:** a multi-process architecture (browser, renderers, network, GPU, media) with a
  hardened IPC protocol and Content Security Policy.
- **Viewer:** a built-in PDF viewer, in progress.

## Building

You need Windows 11, stable Rust (edition 2024) and the Visual Studio Build Tools.

```
cargo test --workspace
cargo run --release -p rsmium
```

The architecture and the project rules are documented in [docs/ARCHITECTURE.md](docs/ARCHITECTURE.md) and
[docs/RULES.md](docs/RULES.md). Code comments, tool messages and the per-area status files
are in Spanish.

## License

Copyright (C) 2026 antiburen

RSmium is free software under the [GNU General Public License, version 3](LICENSE) (`GPL-3.0-only`).
It comes with no warranty. Any third-party data it includes keeps its own license, stated next to it and
listed in [docs/RULES.md](docs/RULES.md).

RSmium is currently a solo project. Issues, bug reports about websites that do not render correctly, and
architectural feedback are very welcome. Pull requests are not being accepted yet.
