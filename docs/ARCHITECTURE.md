# Architecture

## Processes
- **Browser** (privileged): window, tabs, omnibox, profile, network and privacy policy.
- **Renderer** (one per site, sandboxed): HTML, CSS, JS, layout and painting. No network and no disk:
  it asks for everything over IPC, and the browser validates every message as hostile. A document without its origin
  (`sandbox` without `allow-same-origin`) goes apart from the documents of its site that have it (`SiteKey::sandboxed`), so a
  compromised one cannot speak for them.
- **Media** (one per renderer and isolation profile, only while there is an `<audio>` or `<video>`):
  runs the Media Foundation decoders. It receives bytes and returns video frames and samples.
- **GPU** (one per profile; the incognito one only when an incognito window is opened; unless the user
  turns it off): owns the graphics card driver, composites the windows (DirectComposition) and decodes
  video through DXVA (H.264 and HEVC). Renderer sandbox plus win32k and `registryRead`. If it fails, everything
  continues in software; three crashes disable it until restart (`docs/GPU.md`).

Pages are painted into shared memory that the browser composites. A crashed renderer leaves
the tab in an error state without affecting the rest.

## Isolation between sandboxed processes
Each child (renderer, media, GPU) has its own AppContainer: a random package SID, no profile, and its own named
object directory (`\Sessions\<n>\AppContainerNamedObjects\<SID>`), which the browser creates and hands to the
child's token. The token is built with ntdll's `NtCreateLowBoxToken`, which is undocumented: it is Chromium's
lowbox path (`CreateLowBoxToken` and `CreateLowBoxObjectDirectory` in `sandbox/win`), used there since Windows 8.
Tested on Windows 11 (10.0.26300). If that call or any other step fails, the child is not launched
(`sys/src/sandbox.rs`, `launch`). It costs about 30 µs per process (an AppContainer profile cost 20 ms) and leaves
nothing behind if the browser crashes: the directories are temporary kernel objects. No ACL can name a fixed
package SID.

The process and its initial thread are born with a DACL that only admits SYSTEM; before they are allowed to run they
first get the medium integrity label (`NO_READ_UP | NO_WRITE_UP | NO_EXECUTE_UP`) and then the DACL that admits SYSTEM,
the browser and that child. The threads and unnamed objects the child creates carry no label, so their DACL (the token's
default one) does not admit the user. So a thread the child creates later can't be opened even from medium integrity,
and external dump tools fail on it; this is deliberate. Every one of these DACLs, and the object directory, has an entry
for `OWNER RIGHTS` with no rights: otherwise the owner (the user) would implicitly get `READ_CONTROL` and `WRITE_DAC`.
With that entry, a child whose token has the user enabled (media with extensions) would leave the browser without
`WRITE_DAC` on the handles it gets at creation, so that child is born owned by SYSTEM. What the child creates with a
name only names SYSTEM, its logon SID and its package SID, not the user. Neither another child of the same type nor
another low integrity process of the user can open them, not even while they are being born
(`sys/tests/sandbox_vecinos.rs`). The renderer, and the browser before letting any child that asks for it run, require
LPAC (`WIN://NOALLAPPPKG` in the token).

## Frames
The frame tree of each tab exists only in the browser (`rsm-host`, `frames.rs`). A frame's document is just another page of the
renderer for its site; the process key is site, profile and, if the frame is cross-site, top-level site. Documents
without network (`srcdoc`, `data:`) go with whoever wrote them. Every document is a JavaScript realm with its own window; the
initial blank document of a frame is a realm of its container's (created by `rsm-webapi-frames`; the registry of those realms
is `rsm-webapi-core/blank.rs`), and each window only recognizes as its own the objects of its realm.

The browser gives each document an agent (`ScriptContext::agent`): documents of one tab with the same exact origin, the same
`crossOriginIsolated` and the same process share it, and opaque origins share with nobody. `FrameTree` names, with their pages,
the windows of a document's own agent; a renderer has no message to ask for one. The documents of an agent share one
`Runtime`, so they reach each other synchronously: `rsm-renderer/agents.rs` groups the pages (and keeps out a document whose
origin or isolation does not match, whatever number it was given) and `rsm-webapi-core/agent.rs` keeps which realms are in it.
A page alone in its agent keeps its own runtime; when a second one joins, the group holds it and lends it to whichever page is
being served, while the others' trees and views are lent to their windows, because the code that runs may read and change
them. A document that goes away (navigated or removed) keeps its objects but is inert: its `Host` is swapped for one that does
nothing, and its realm lives while something reaches it. A message between members still goes through the browser
(`WindowRef::Member`, only between pages of one agent), which sets its origin.

The browser sets each document's origin, its top-level site and its isolation, and applies the embedding policy
(`host/embed.rs`) before delivering anything. A renderer names another window with a relative reference that the browser
resolves; the browser sets the origin of a message itself. Speaking on behalf of another page gets the renderer killed.

Messages use the workers' format (`webapi-core/worker.rs`), serialized to bytes by `webapi-core/message.rs`; the browser checks their
shape. Transferred ports are identified in each document by numbers handed out by the browser (`rsm-host`, `frames/ports.rs`): a port that
nobody gave to a page does not exist for it.

Each frame paints into its own surface. The renderer that contains it says where it goes, how it is clipped and what covers it; the browser composites
and dispatches the mouse with that same data, so whatever the user sees is what receives the click.

## Permissions policy
`rsm_net::permissions_policy` holds the one policy of the platform: for each document the browser computes which features it
may use from the parent's policy, the frame element's `allow` and `allowfullscreen` attributes and the `Permissions-Policy`
header of every document on the way down. Features: `fullscreen`, `picture-in-picture`, `cross-origin-isolated`,
`clipboard-read`, `clipboard-write`, `camera`, `microphone`. The result
travels in the `DocContext` of the page; the browser checks it before granting anything and the renderer only receives the
bits (`ScriptContext::features`) to answer its scripts.

## Permission decisions and capture devices
The browser keeps what the user decided per top-level origin and sends each document only what it may see: the tab gets its
own origin's decisions and a frame only the ones the permissions policy can delegate (geolocation, camera, microphone), in
`ScriptContext::permissions` and, when they change, `PermissionStates` (`permissions.query` and its `change`). The device
list is filtered in the browser (`rsm-host`, `host/capture.rs`, with `rsm-capture`): a renderer never receives the name or
identifier of a device its document may not show. Without permission there is one blank entry per class that is present.
The list itself is read by the capture process (`rsm-captureproc`), asked without waiting on the browser thread, one read
at a time; a driver that crashes or hangs costs that process. Reading real devices from inside its sandbox is not checked
yet: only the test mode offers capture, with a made-up list.

`getUserMedia` (audio, test mode only) goes permission, then indicator, then device. The browser keeps each request
(`rsm_capture::sessions`): one question per document, whose answer lasts only as long as the document; the interface is
told to show the indicator and the device is opened only once it says it was painted. The renderer receives the ring,
read only, after the capture process confirms the stream. Revoking the permission, "stop using", leaving or closing the
page and losing its renderer close the stream. The renderer cannot ask for camera or microphone through the generic
permission message.

## Clipboard
The browser owns the clipboard. `navigator.clipboard` (`rsm-webapi/clipboard.js`) checks what the page can check for itself
and the browser checks it again (`host/clipboard.rs`): secure context, permissions policy, keyboard focus and, to write, a
recent user input (at most 16 writes per input). Reading always ends in a user decision: the browser turns the request into a
`ClipboardRead` permission question and only then reads; a renderer cannot ask for that permission any other way. Keyboard
Copy and Cut are answered by the page with the command number the browser gave it, once. Text and HTML travel in the message
and image pixels (BGRA) in chunks before it; the engine converts them from and to PNG, so no process that touches the system
clipboard decodes page data. In test mode the pages' clipboard lives in memory.

## Cross-origin isolation
COOP `same-origin` and COEP (`require-corp` or `credentialless`) on a top-level document of a secure context open an
isolated group (`rsm_net::isolation`). The browser decides it with the headers it received itself; the renderer only gets
`crossOriginIsolated` in `ScriptContext` and picks the resolution of its clocks with it (5 us; 100 us outside), always with a
random jump per interval like Chrome. An isolated document goes in a process per origin marked as isolated
(`SiteKey::isolated`, `host/isolation.rs`), never shared with a non-isolated one; a frame of another origin goes in its own,
with the origin at the top.

- Requests: they carry the document's COEP (`Request::embedder_policy`). `require-corp` blocks `no-cors` responses from
  another origin without `Cross-Origin-Resource-Policy`; `credentialless` lets them through without cookies. `rsm-net` does it
  before handing over a single byte.
- Frames: inside a document with COEP, a frame's document has to carry it (and CORP if it is from another origin); otherwise the
  frame stays empty. The capability reaches a frame according to the permissions policy (`cross-origin-isolated`, by default only
  to the same origin). The PDF viewer runs no scripts and is never isolated.
- Dedicated workers: their script is requested with destination `worker` in `same-origin` mode and, if whoever creates it has
  COEP, it has to carry it (the static imports of a module worker do not); they inherit `crossOriginIsolated` from their creator.
- Windows: `window.open` and targeted links open tabs that form a browsing context group, which only the browser knows
  (`rsm-host/windows.rs`). A renderer names another window with a relative reference (`Opener`, `Popup`, `Window`) and the
  browser decides who reaches whom; `noopener` and a `Cross-Origin-Opener-Policy` switch keep or take a window out of the
  group. An opened window has its own agent. Whoever opened it is told its URL (`WindowState::Location`) only while it shows a
  document of its exact origin (not opaque, same private browsing and `crossOriginIsolated`): decided at each commit, and sent
  to the opener before the new document is sent to its renderer.

## IndexedDB
The data lives in the browser (`rsm-idb`), with one engine per profile: the normal one writes a log per partition and origin,
encrypted with DPAPI like the rest of the profile; the incognito one lives only in memory. The renderer has the API (`rsm-webapi-idb/idb.js`,
on top of primitives in `idb.rs`) and talks to the engine through an asynchronous stream of lists (`rsm_idb::tlv`) in `Idb` messages;
workers send theirs up through the window that created them. The partition and the origin are set by the browser; the identifiers of
connections, transactions and requests are chosen by the renderer and checked by the engine. Index keys and generated keys
are evaluated on the stored clone with `rsm-webapi` functions that the browser passes to the engine.

## Opaque responses
A renderer never needs the body of an opaque response to a script's `fetch()`: the browser keeps it (`rsm-host`,
`parked.rs`) and the renderer gets the opaque head with a number that only its document can use. With that number a
service worker gives it as an answer and Cache Storage (`rsm_cache::Bodies`) stores it, status, headers and body, from
what the browser holds; `match` hands back a new number. What a renderer says of an opaque response is never stored.
Its quota padding is assigned by the browser from the partition, the response URL and the random number `rsm-net` gave
the network response (kept by the HTTP cache), never from the content. What the browser holds is budgeted by the same
size plus padding, so that an eviction tells nothing `estimate()` does not: per site first, never one that is being
read. One copy of each body however many read it (a reader gets the next piece as it consumes the previous one); above
64 MiB in memory, bodies go to temporary files sealed with an in-memory key (`rsm_sys::scratch`), never in incognito.

## Devices of the machine
A renderer only says what its document wants (`ToBrowser::Device`): a request number and two flags. The browser
checks that the document is a secure context inside its `Permissions-Policy`, asks the user for the permission of
the tab's origin, is the only process that talks to Windows, and answers only documents that are still there and
visible. Location (`rsm_devices::location`, `rsm_sys::location`) runs the system provider only while a granted
request is in a visible tab. Game pads need no permission: a document that may use them (`Permissions-Policy:
gamepad`) hears of them only after a button is pressed while it is visible, and they are read only while one of
those documents is on screen (`rsm_devices::gamepad`, XInput in `rsm_sys::gamepad`). Motion sensors need no
permission either: only secure contexts, `accelerometer`, `gyroscope` and `magnetometer`, read while a page that
wants them is on screen, rounded and at most 60 times a second (`rsm_devices::sensors`, `rsm_sys::sensors`).

## BroadcastChannel and Web Locks
The browser distributes them (`rsm_coord::CoordHub`). The scope is that of `localStorage`: profile (normal or
incognito), partition and origin, which the browser takes from the document; an opaque origin only finds itself. The
renderer (`rsm-webapi-coord`) only picks channel and request numbers, private to each document or worker, in
`Broadcast`, `Locks` and `CoordGone` messages. Each message goes out once per receiving client, with the list of its
channels; what is unacknowledged is capped per client and per process, and above the cap it waits in the browser, in
order; a sender with much waiting is held back by its send window. Whatever a document or a worker held is released when it goes away (navigation, close, terminated worker or
crashed renderer), and a document with channels or locks does not enter the back/forward cache.

## SharedWorker
The browser owns them (`rsm_host`, `shared_workers.rs`). In the page, `new SharedWorker` creates a channel, keeps one
end as `port` and hands the other to the browser; in the worker it arrives with `connect`. Each one runs in a hidden
page, like a service worker, in the renderer of the script's site. The browser builds the key from what it knows of the
document, never from the renderer: incognito, top-level site, whether an ancestor is cross-site, creator origin, URL
and name. The `Content-Security-Policy` of the script's response rules the worker: the browser reads it itself and judges
every request of the hidden page with it, whatever worker the renderer says is asking. A `blob:` or `data:` script has
no response: the worker inherits the policy the browser holds for the creating document, a `data:` one gets an opaque
origin, and the bytes of a `blob:` travel from the creator's renderer (they live there) under the message window, taken
only when the worker is created. Asking for an existing key with another type, credentials or secure context fails with
`error`; so do a script of another origin, a document of opaque origin and what `worker-src` or the site settings block.
Documents only talk to the worker through message ports, routed like any port across windows. It closes as soon as no
document is connected, on `close()`, when its script fails and when its site's data is cleared; if its renderer dies the
ports go silent and the next `new SharedWorker` starts another. Limits: 16 per origin and top-level site, 32 in total,
256 connections each.

## Media
```
network (browser) --bytes--> media process --NV12 in shared memory--> renderer --> compositor
                                  |--f32 samples in a ring--> browser --> WASAPI
browser: master clock (control block read by the other two)
```
- The codecs are Windows'. They are not in the renderer because `MFStartup` fails without reading the
  machine's registry, and the renderer sandbox is not relaxed for anything.
- **Strict** profile (MP4, MP3, AAC, WAV, FLAC): the renderer sandbox plus the
  `registryRead` and `lpacAppExperience` capabilities (without the latter, every Media Foundation seek spends
  ~300 ms of CPU; see `docs/estado/medios.md`). **Extensions** profile (WebM): additionally without LPAC or restricting lists in the
  token, because Windows only finds VP8/VP9, which come in a package, with the user's
  identity. Each profile is a separate process; the extensions one is only launched for WebM and only if the
  user allows it in the settings (off by default), and the browser checks that at launch.
- The media process does not see URLs, cookies or headers, and whatever it says is validated as hostile. The
  renderer receives the video frames in read-only sections. If it dies, its elements receive
  `error` and nothing else.
- Downloading goes through the network broker with range requests and only advances as far as the
  media process asks; the media process keeps at most 16 MiB per player.
- The audio device is opened by the browser, which only receives already decoded samples. If nothing
  is going to play, it is not opened: a null sink keeps the pace.
- The `HTMLMediaElement` state machine (`rsm-media::element`) is pure: no DOM and no processes.
- Media Source Extensions: the renderer demultiplexes the fragmented MP4 the page appends (`rsm-media::fmp4`), decides which
  samples remain and computes `buffered`; the samples go, through the browser, to the media process, which stores them and
  decodes them like those of a file. There is no network: the `blob:` URL only links the element to its `MediaSource`.

## WebSocket and EventSource
```
page (JS) --Host::ws_*--> engine --ToBrowser::Ws*--> browser (rsm-host: network/sockets.rs) --rsm_net::WebSocket--> server
                 <--WsNotice-- <--ToRenderer::Ws*--  (one thread per connection)
worker --Up::Ws*--> page (dispatches by identifier) --> same as above
```
- Connections are opened only by the browser. The renderer picks a connection number per document and asks to open, send,
  close and abort; the browser checks that the page and the document belong to it, validates the URL again (scheme,
  mixed content, banned ports, local network on the resolved IP, cookies with their third-party policy) and enforces the
  limits (connections per page, per origin and in total, send rate, queues bounded in bytes, and received messages of up to 128 MiB, in
  parts over the IPC). Every message coming back carries the document: anything from an earlier one is discarded. Navigating, closing the tab or
  the renderer dying aborts its connections.
- Each request to open says which worker asks (0, the document) and the browser applies the `connect-src` of its headers:
  the document's, a network worker's script response, the service worker's or `SharedWorker`'s script. The renderer
  already checks it; the browser does not rely on that. Policies from `<meta>` are only applied by the renderer.
- `rsm_net::ws` is the client (RFC 6455 over HTTP/1.1); `wsframe` holds the frames and messages, pure and tested with
  hostile inputs. A worker asks the page that created it for its connections, as it does with `fetch`.
- `EventSource` has no path of its own: it is written in JavaScript (`webapi-ws/eventsource.js`) on top of `fetch` with a streaming body,
  in windows and workers.

## WebGL
```
page --WebGLRenderingContext (webapi)--> State::apply (webgl) --valid commands--> RemoteGl (renderer)
   --ToBrowser::Gl--> browser (rsm-host: graphics/webgl.rs) --ToGpu::GlCommands (4 MiB chunks)--> GPU process:
   Server (webgl-gpu): Assembler + State::apply again --> Direct3D 11 (the compositing device)
   <--FromGpu::GlReply (Ok, Lost, Rejected, pixels in strips)-- browser <--ToRenderer::Gl--
```
- The renderer never touches the GPU. Every call is validated against the GL state in `rsm-webgl`; those that produce an error are recorded
  for `getError` and are not sent. The GPU process applies every command it receives to the same state and, if any does not pass, the
  renderer is lying: the context is lost. Shaders are compiled on both sides with the same compiler; the
  GPU process translates to HLSL and compiles with `d3dcompiler_47.dll`.
- Format: `rsm_webgl::gl::cmd` (commands) and `rsm_webgl::gl::remote` (requests and replies). Pixel reads
  go in strips that fit in one message. The embedder provides a `WebGlBackend` (`Host::webgl_backend`); `RemoteGl`
  implements it on top of a function that sends a message and waits for its reply, and the GPU process creates one
  `rsm_webgl_gpu::Server` per context and hands it the contents of each `GlCommands` (details in `docs/GPU.md`, 5.4).
- Direct3D is in a single place: `rsm_sys::gpu` (`gpu::gl` is what WebGL adds on top of the same device).

## Crates (each one only depends on the earlier ones listed)
| Crate | Depends on | Role |
|---|---|---|
| sys | - | operating system calls (one of the `unsafe` crates): Win32 windows, TLS (Schannel), CNG, IPC, sandbox, Media Foundation, WASAPI; Direct3D 11 and DirectComposition (`docs/GPU.md`) |
| arch | - | CPU instructions (one of the `unsafe` crates, no operating system): prefetch hints (`prefetch_read`) and safe SIMD (`simd`) |
| codec | - | inflate, gzip, zlib, brotli, zstd, checksums, base64 |
| url | - | URL Standard, origins, registrable domain |
| shmem | - | memory shared between threads in safe Rust: the store of `SharedArrayBuffer` and of shared WebAssembly memories |
| encoding | - | Encoding Standard: encodings, BOM, prescan and detection |
| net | sys, codec, url, tls | HTTP/1.1 and HTTP/2, cookies, cache, HSTS; Schannel TLS, or our own TLS 1.3 behind an off switch |
| dom | - | arena tree |
| html | dom, encoding | tokenizer and tree construction |
| css-syntax | - | CSS tokenizer and cursor, serialization utilities, limits against hostile stylesheets |
| selectors | css-syntax, dom | Level 4 selectors: parsing, specificity and matching against the DOM |
| css-values | css-syntax | values, `calc()`, colors, property table, shorthands, declarations, `@media` |
| css | css-syntax, selectors, css-values, dom | facade: stylesheets, cascade, computed styles, invalidation; re-exports the interface of the previous three |
| js-base | - | JS engine base: 8-byte value, strings, number-text conversion, BigInt, Unicode tables |
| js-syntax | js-base | JS engine front end: lexer, AST, parser with early errors, regular expressions |
| js-compiler | js-base, js-syntax | JS engine compiler: AST to bytecode, scopes and captures |
| js | js-base, js-syntax, js-compiler, shmem | VM, GC, builtins, `Intl` and modules, without knowing about the DOM; re-exports `Value` from js-base |
| wasm | shmem | WebAssembly: decoder, validator and interpreter (no JIT), store and instantiation |
| webapi-wasm | wasm, js, webapi-core | WebAssembly JS API (web API area) |
| image | codec | PNG, JPEG, GIF, WebP, BMP, ICO |
| idb | codec | IndexedDB: keys, message format and the browser's storage engine |
| crypto | sys, url | WebCrypto: algorithms, key formats (DER, JWK) and operations; TLS crypto base (`prim`: own SHA-2, HMAC/HKDF, ChaCha20-Poly1305, AES and AES-GCM, X25519, CNG behind the same interface for the rest; `x509`) |
| tls | crypto | own TLS 1.3 client without I/O plus a blocking stream: records, handshake, key schedule, verifier interface (used by net only behind `own_tls13`, off) |
| cache-wire | idb | Cache Storage: format of the messages between renderer and browser (the receiver validates) |
| coord | sys, url, protocol | `BroadcastChannel` and Web Locks, browser side, without I/O: channels, locks, queues and per-process limits |
| sw | idb, url | service workers, browser side, without I/O: registrations, job queues, life cycle, clients and messages |
| cache | sys, idb, cache-wire, protocol | the browser's Cache Storage: caches per partition, queries, batches, quotas and filling, and the thread that serves the renderers (`hub`) |
| capture | sys, protocol | camera and microphone, browser side: the broker of the capture process, per-site identifiers and what each document may see |
| devices | sys, url, protocol | devices of the machine, browser side: who may ask for them, which requests are alive and what each document is told; the providers that talk to Windows are in `rsm-sys`, with fake ones for tests |
| text | codec | TrueType/CFF, shaping, glyph rasterization |
| gfx | text | display list and rasterizer |
| media | - | `HTMLMediaElement` state, formats, fragmented MP4, YUV to BGRA, compositing, shared memory |
| webaudio | - | Web Audio DSP: node graph, `AudioParam`, channel mixing, resampling (no JavaScript) |
| layout | dom, css, text | box and fragment tree |
| codecs | arch (sys and media in tests) | our own decoders (Opus, Vorbis, MP3, FLAC and VP9; VP8 pending): media process and, for `decodeAudioData`, renderer |
| webapi-host | dom, css, webgl | web API contracts with the embedder: `Host` trait, 2D canvas (`CanvasBackend`, paths), WebGL (`WebGlBackend`) |
| webapi-core | url, dom, html, css, js, idb, crypto, shmem, webapi-host | web API core: DOM, events, CSSOM, forms, network, canvas surfaces, workers, global setup; calls the areas through hooks (`areas.rs`) |
| webapi-webgl | dom, js, webgl, webapi-host, webapi-core | WebGL 1 and 2 for scripts |
| webapi-canvas | css, js, webapi-host, webapi-core | 2D canvas for scripts: 2D context, `Path2D`, gradients, patterns, `OffscreenCanvas`, `createImageBitmap` |
| webapi-idb | idb, js, webapi-host, webapi-core | IndexedDB for scripts (`idb.js`) |
| webapi-sw | idb, sw, js, webapi-host, webapi-core | service workers for scripts: `navigator.serviceWorker` and `ServiceWorkerGlobalScope` (`sw.js`); off unless the integrator asks for it |
| webapi-media | dom, js, media, webapi-host, webapi-core | `HTMLMediaElement`, text tracks and Media Source Extensions |
| webapi-crypto | crypto, js, webapi-core | WebCrypto (`crypto.subtle`, `CryptoKey`) |
| webapi-streams | codec, js, webapi-core | Streams (byte streams and BYOB, pipes, transfer), `TextEncoder`/`DecoderStream`, `CompressionStream` (`streams.js`) |
| webapi-navigation | dom, js, url, webapi-host, webapi-core | the document's history (`history`, fragment and same-window navigations) and the Navigation API: `navigation`, the `navigate` event, `intercept()` (`navigation.js`) |
| webapi-perf | js, webapi-host, webapi-core | performance timeline: `performance`, `PerformanceObserver` and its entries (navigation, resource, paint, layout shift, long task, user input) |
| webapi-cssom | css, dom, js, webapi-host, webapi-core | CSSOM: `element.style`, `getComputedStyle`, `CSS`, sheets, rules and `MediaList`; Web Animations (`animations.js`) |
| webapi-fonts | js, webapi-host, webapi-core | `document.fonts` (`FontFaceSet`) and `FontFace` |
| webapi-audio | js, webaudio, media, codecs, webapi-host, webapi-core | Web Audio for scripts (`audio.js`, `decodeAudioData`) |
| webapi-coord | js, webapi-host, webapi-core | `BroadcastChannel` and Web Locks for scripts (`coord.js`); the browser does the distribution |
| webapi-tasks | js, webapi-core | `scheduler` and `TaskController` (`scheduler.js`), `Observable` and `EventTarget.when` (`observable.js`), `ReportingObserver` (`reporting.js`) and `requestAnimationFrame` in dedicated workers (`frames.js`) |
| webapi-credentials | codec, js, webapi-host, webapi-core | passkeys (WebAuthn) for scripts: `navigator.credentials`, `PublicKeyCredential`; the browser decides and talks to the authenticator |
| webapi-capture | js, webapi-host, webapi-core | `navigator.mediaDevices` (`enumerateDevices`, `devicechange`) for scripts; the browser decides what each document sees |
| webapi-devices | js, webapi-host, webapi-core | devices of the machine for scripts: `navigator.geolocation` (`geolocation.js`), game pads (`gamepad.js`) and motion sensors (`sensors.js`); the browser checks, asks and is the only one that talks to Windows |
| webapi-dom | dom, html, js, webapi-core | Loose DOM for scripts: `TreeWalker` and `NodeIterator`, HTML and XML serialization, `DOMParser` and `XMLSerializer`; `ResizeObserver`, `IntersectionObserver` and `DataTransfer` (`datatransfer.js`) |
| webapi-ws | js, webapi-host, webapi-core | `WebSocket` and `EventSource` (`eventsource.js`) for scripts |
| webapi-net | url, html, js, webapi-host, webapi-core | `fetch`, `Request`, `Response`, `Headers`, `XMLHttpRequest` and `navigator.sendBeacon` for scripts (their object data and the requests in flight stay in webapi-core) |
| webapi-svg | dom, js, webapi-host, webapi-core | SVG DOM for scripts: geometry, `getCTM`, text metrics and the animated value classes (`svgdom.js`) |
| webapi-frames | dom, html, js, url, webapi-host, webapi-core | other windows for scripts: `parent`, `top`, `contentWindow`, cross-origin objects, `postMessage`, `window.open`, `opener` and the initial blank document of frames |
| webapi-fullscreen | dom, js, webapi-core | Fullscreen API for scripts: requests, events and the `webkit` names |
| webapi | url, dom, html, css, js, webapi-host, webapi-core and the areas | facade: `Window`, worker thread, hook table; re-exports the interface of all of them; geometry, network and storage are provided by the embedder |
| webgl | - | GLSL ES to HLSL, validated WebGL GL state, commands and messages with the GPU process |
| webgl-gpu | sys, webgl | WebGL command executor on Direct3D 11 and context server (GPU process) |
| editing | css, dom, url, text, layout | text editing: fields, forms (state and submission), selection, caret movement, find and copy (no JavaScript) |
| anim | css, dom, webapi-host | CSS transitions and animations and `Element.animate()` (no JavaScript) |
| canvas | gfx, image, text, webapi-host | 2D canvas rasterizer (no JavaScript; tainting is decided by webapi) |
| svg | url, dom, html, css, image, text, gfx, layout | SVG to drawing commands, its geometry and hit testing (no JavaScript) |
| compose | gfx, layout, text | display list recording with its damage, and composition of frames (scrolling without the page); no DOM or scripts |
| engine | the renderer ones | page lifecycle, style, layout and painting |
| protocol | - | browser-renderer messages, with decoding that validates everything |
| host | sys, url, net, protocol, media, idb, coord, gfx, text, webgl, webapi, strings, profile, host-base, gpuhost, mediahost | broker: orchestration of renderers and of the media and GPU processes, network broker, frames, ports, sockets, the browser's IndexedDB; never the renderer or the engine (`prohibido`) |
| profile | sys, url, protocol | browser profile (broker only): encrypted files, `localStorage`, passwords, downloads, language |
| renderer | sys, url, image, text, gfx, protocol, engine, media, webapi, webgl, strings | sandboxed renderer process: page engines, compositor, fonts, identity read from the environment; never network, broker, profile or other processes (`prohibido`) |
| gpuproc | sys, media, protocol, webgl, webgl-gpu | isolated GPU process: window compositing, video with DXVA, WebGL on Direct3D 11 |
| mediaproc | sys, media, protocol | isolated media process: Media Foundation on hostile data, talks only to the browser |
| captureproc | sys, media, protocol | isolated capture process: the only one that talks to camera and microphone drivers; lists devices and writes open streams into shared memory |
| host-base | sys, protocol | what the broker's side shares to launch and attend processes: waiting for a startup, giving a process up for hung, sending to a renderer, the queue to the interface thread |
| gpuhost | sys, protocol, gpuproc, webgl, host-base | the browser's side of the GPU process: launch and watch, windows, video, WebGL orders, frame pacing |
| mediahost | sys, url, net, protocol, media, profile, mediaproc, gpuhost, host-base | the browser's side of playback: players, range downloads, mixing of the tabs' audio |
| strings | - | user interface strings (no broker types); used by renderer, broker and application |
| rsmium | all | application, user interface and process orchestration |
| xtask | - | project tools (`cargo x`): checks, test levels and suite minimums |

## Where `unsafe` lives
`unsafe` is confined to a few small crates, one per reason (RULES, rule 3), so that each one can be audited on its
own and the rest of the code is safe Rust by construction:

| Crate | Reason | Notes |
|---|---|---|
| sys | operating system calls (FFI) | the only crate that knows the OS; a Linux port replaces its insides, not its API |
| arch | CPU instructions: prefetch, SIMD, later PCLMUL CRC and similar | no OS and no FFI, so it builds unchanged on Linux; layer 0, any crate may use it |
| jit-mem (future) | executable memory for a JIT | never writable and executable at the same time (W^X); created only when a JIT is approved (rule 11) |

The list is `CRATES_UNSAFE` in `crates/xtask/src/confinamiento.rs`. `cargo x comprobar` checks:
- the compiler side: the workspace lints say `unsafe_code = "forbid"` and every other crate inherits them
  (`[lints] workspace = true`); as a second layer, every target root outside the list (`lib.rs`, `main.rs`, `tests/*.rs`,
  examples, benches, `build.rs`) starts with `#![forbid(unsafe_code)]`, and every `lib.rs` with
  `#![doc(test(attr(forbid(unsafe_code))))]` for its doc tests (among the inner attributes at the top of the file,
  before the first item: not inside a `mod` or under `cfg_attr`). Every manifest uses `edition.workspace = true` and the
  workspace edition is 2024 (where `#[no_mangle]`, `#[link_section]` and `extern` blocks need `unsafe`). Nothing may
  lower the lints: `.cargo/config.toml` holds exactly the `x` alias, and the CI workflows use no `--cap-lints` and no
  `-A` in `RUSTFLAGS`, and set no `RUSTC`, `RUSTDOC`, `RUSTC_WRAPPER` or `RUSTC_WORKSPACE_WRAPPER`; there is no
  `rust-toolchain` file (one with `path` would swap `rustc` for any program); no target sets its own `edition`; in a PR,
  CI also runs the base branch's xtask against the PR tree;
- the manifests fail closed: anything the TOML reader does not understand (`"""`, `'''`, `\u` escapes, unknown values)
  is an error, since it could hide a `[lints]` table;
- the text: `unsafe`, `allow(unsafe_code)` (even split across lines), `proc_macro` and `unsafe` in documentation
  examples (fenced or indented blocks in `///`, `//!`, `#[doc]` and Markdown; `doc = <macro>!` only as `include_str!` of
  a `.md`) only in files that belong exactly to a listed package (not to a package
  nested inside it). File extensions are compared case-insensitively (`a.RS` is `a.rs` on NTFS). FFI (`#[link]`,
  `link_name`, `link_ordinal`, `extern` followed by a block or an ABI string) only in `rsm-sys`. Each listed crate also
  has its own banned constructs: `rsm-arch` is `#![no_std]` with no `extern crate` at all (it detects the CPU itself),
  without `no_mangle`, `export_name`, `link_section`, `global_asm`, `std::fs`, `std::process`, `std::net`...; none of
  them pulls code from outside its folder (`include` in any form, `path` in any attribute, `[lib] path`, `build`). In
  the other crates, `#[path]`, `include!`, `include_str!` and `include_bytes!` take a literal path that stays inside
  their own package (except the shared test code in `RUTAS_ENTRE_PAQUETES`), and cannot be renamed;
- the disk, without `.gitignore` or shortcuts: no versioned linkable or executable binaries (`.lib`, `.a`, `.o`, `.obj`,
  `.dll`, `.so`, `.res`, `.exe`... or an `ar` archive under any name; a static library with a `.CRT$XCU` initializer
  runs native code without one line of `unsafe`). What the walk skips (`.gitignore`, build folders, links) is walked
  too, wherever it is: a `.rs`, a linkable binary or a symbolic link there is an error, and only this xtask's own build
  folder is left out, with a warning; no build folder inside `crates/`;
- the workspace: everything Cargo can build is a reviewed member. No path dependency to a folder that is not a member
  (Cargo would build it even inside `target-*` or an ignored folder), no `[package]` outside the members, no member in
  a folder that is not reviewed, no local package in `Cargo.lock` missing from the graph, and no procedural macros
  (`proc-macro = true`): their expansions carry `unsafe` that the lint does not see;
- build scripts: found on disk the way Cargo finds them (`build.rs` in each package folder, any case), and only for the
  crates in `SCRIPTS_DE_COMPILACION` (same file; today `crates/browser`, to embed the Windows manifest), whose script
  must equal, word for word, the approved copy kept there; no `build =` key.
The allowed crates declare their own lints instead:
`rsm-arch` adds `unsafe_op_in_unsafe_fn` and clippy's `undocumented_unsafe_blocks` and `missing_safety_doc` as errors.
Each one exposes a small safe API, documents every block with `// SAFETY:`, has its own tests and gets a security
review on every change. Unsafe code is never moved into a general-purpose crate "because it is convenient": a new
reason is a new entry in the list, approved by the coordinator.

System fonts reach the renderers without a copy (RAM): only files of the Windows font folder on a fixed local disk,
which the broker keeps open without sharing writes or deletes for as long as it lives, are borrowed by the renderer
(`FrozenMemory::from_broker`); any other font file is copied. The renderer cannot check that promise: it trusts the
broker, which started it and can already write its memory. `rsm-text` caches little of a font and rereads its tables,
so the guarantee is that the bytes cannot change, never that the parser would survive it (see `renderer/src/fonts.rs`).
While the browser runs, a font it has served cannot be replaced or uninstalled.

## Pipeline
bytes -> html -> DOM -> css -> layout -> display list (gfx) -> pixels -> shared memory -> window

## How to work on the project at scale
The project grows with many agents working in parallel, each on its own copy, and a coordinator who merges.
To keep that from collapsing:

1. **Read the crate sheet** (`crates/<crate>/README.md`): purpose, allowed dependencies, interface,
   security invariants, how to test it and key files. Only the crates of the task are touched.
   A new dependency between crates is declared in `pruebas/capas.txt` (layer and allowed dependencies;
   `comprobar` fails if a `Cargo.toml` uses one that is not allowed or that is in the same or a higher layer) and in the sheets.
   The table above is a guide; the source of truth is `pruebas/capas.txt`.
2. **Every agent uses its own `CARGO_TARGET_DIR`.** The tools do not use git: whatever needs a
   diff receives it on standard input.
3. **While working:** `cargo x probar afectado <paths>` (test affected; or with the diff on standard input)
   tests the touched crates and all those that depend on them, using the graph of the `Cargo.toml` files.
   `cargo x probar humo` (smoke test; under a minute with a warm build) checks that the main path is still alive.
   With several agents on the same machine, `RSM_PRUEBAS_PROCESOS=2` (or `--procesos 2`) is advisable: the tests
   that launch renderers and media processes run with few threads and one copy at a time.
   A test that `probar` marks `INESTABLE` (flaky) is a failure (RULES, rule 9); `--repetir N` helps reproduce it.
4. **Before submitting:** `cargo x comprobar` (check: formatting, clippy, `unsafe`, dependencies, private data,
   protocol tags, crate sheets) and `cargo x probar afectado`. The coordinator, on the diff of the
   submission: `git diff | cargo x vigilar-pruebas` (watch tests), `git diff | cargo x vigilar-alcance --declarados <list>` (watch scope)
   and, before merging, `cargo x probar completo` (full test run).
   **Every submission lists the files it touches** (one path per line; it is the `--declarados` list). Without
   an explicit assignment, nothing is run that rewrites files outside that list (`cargo fmt` without a file,
   `cargo fix`, scripts over file trees): RULES, rule 10.
5. **Testing rule** (RULES, rule 8): a test is not weakened to make it pass; if that is needed, it is
   declared and justified in the report. Every fix comes with its regression test. The figures of the
   external suites are in `pruebas/minimos.txt` and only go up; `cargo x probar nocturno` (nightly run) checks them.
6. **Protocol:** each area has its tag range declared next to the enum (`crates/protocol/src/msg.rs`);
   a new message takes the next free tag of its area, and a new area reserves a block of 100 starting at 200.
7. **Status:** what works and what does not is recorded in the file for its area in `docs/estado/`, never in
   a shared file. A new area is a new file linked from `docs/STATUS.md`.
8. **Large files:** `comprobar` warns above 2,000 lines; the file is split before it keeps growing.
   The split of the large crates is proposed in `docs/CRATE-SPLIT.md`.
   Against catch-all crates, `pruebas/capas.txt` sets line budgets per crate (25,000) and
   per top-level module (6,000): a warning from 90 %, an error when exceeded unless there is an exception with an expiry
   date. `comprobar` shows the largest crates and how much they have grown since the previous measurement.
9. **Contracts between crates:** the public interface of each crate is in `api/<crate>.txt` (`cargo x api`
   regenerates it). `comprobar` fails if it changes without updating the file, and `vigilar-alcance` flags every change
   to `api/` and to `pruebas/capas.txt` for the coordinator to review. Changing an interface is changing a
   contract: it is declared in the submission.
10. **Binary and RAM budgets** (`pruebas/presupuestos.txt`, maximums just like the minimums): the size of the
   release executable and what each crate contributes (linker map), and the private memory of the browser and
   of its renderers on `pruebas/paginas/` (served on 127.0.0.1). `cargo x presupuestos` measures them; the
   nightly run fails if anything goes over and suggests lowering them if there is a lot of headroom. Raising a budget is justified like
   lowering a minimum (`vigilar-pruebas` flags it).

## Testing at scale
- **Levels:** `humo` (smoke: build everything and run `pruebas/humo.txt`), `afectado` (affected: touched crates and their dependents),
  `completo` (full: the whole workspace), `estres` (stress: `rsm-js` and the collector and WebAssembly tests of `rsm-webapi`, with the collector at every safepoint) and
  `nocturno` (nightly: full, plus external suites with their minimums, budgets and, as a parallel job, `estres`).
- **Our own runner:** `probar afectado|completo` builds with cargo and runs the test binaries in
  parallel (`--paralelo N`, by default a quarter of the cores, up to 4). Order: what failed recently,
  the touched crates, and the rest from longest to shortest according to the history, so that the work finishes
  sooner. The tests that launch processes (renderers, GPU, media) go afterwards, one at a time and with nothing else
  running, because they are the most sensitive to load. Whatever fails is rerun alone (`FALLA SIEMPRE` (always fails) or
  `INESTABLE` (flaky); both are failures). Documentation tests are run by cargo.
  `--cargo` falls back to plain `cargo test`.
- **History:** each binary leaves a JSON line (duration, tests, result, failures) in
  `<CARGO_TARGET_DIR>/rsm-xtask/historial.jsonl`, outside the repository. `cargo x historial` shows the
  slowest ones with their trend and those that have failed or been flaky in their last ten runs.
  The output of the failed attempts of each `FALLA SIEMPRE` or `INESTABLE` stays in `rsm-xtask/fallos/`
  (the 100 most recent files) and the warning gives its path.
- **CI:** on every PR, `comprobar`, `humo` and `afectado` on the diff against the base; on every push to `main`,
  `completo`; every night, `nocturno`. `afectado` is exact with respect to the crate graph (a change outside
  the crates, in manifests or configuration, tests everything), so whatever is merged has passed every
  test it could change. So that two PRs merged at the same time do not break `main` without anyone noticing, the
  branch must be up to date with `main` before merging (GitHub branch protection, which is enabled by hand), and
  the `completo` of every push to `main` and the nightly run check everything again.
