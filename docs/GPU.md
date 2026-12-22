# GPU acceleration

Status: **phase 2 in progress** (approved profile: the one in 2.5, on by default). Done and tested end to end: a real
GPU process (`rsmium::gpu`, launched by `host::gpu`) with heartbeat, fallback to software and a blocklist; the window is
presented through DirectComposition from it without the browser loading the driver; incognito has its own GPU process;
a setting in Settings > System and `--sin-gpu` (run without GPU). Also done: H.264 video through DXVA in the GPU process
(2.7); measurements in 4.4.

Failure tests (`crates/browser/tests/gpu.rs`, the whole application with its real processes): a GPU process that hangs,
that is hostile (garbage at startup), that crashes, that loses the device, that answers with surfaces nobody asked for
or with a handle that is not a surface, that tries to write into the window's pixels, no GPU, and a blocklisted driver.
In every case each capture comes out painted, the UI never blocks for more than an instant (the largest gap between
script steps is measured: at most 0.9 s in the hardest test, the maximum allowed is 1.5 s) and, after three crashes, the
GPU stays disabled with the window on GDI. The UI never waits for the GPU process to create a surface, and waits at most
300 ms for a frame to be uploaded: if it does not arrive, the window falls back to GDI immediately.

Every isolated process starts in silent error mode (`sandbox::QUIET_ERROR_MODE`): NVIDIA's screen capture
(`nvspcap64.dll`) injects itself into processes that use Direct3D and the signature policy blocks it; without that mode,
Windows showed a "Bad Image" dialog (0xC0000428) on the desktop and the process waited for it to be closed.

Prototype: `rsm-sys::gpu` (Direct3D 11, DXGI and DirectComposition with our own FFI), `Demuxer::video_decoder_gpu` (DXVA),
`sandbox::Relax` with three new relaxations (`win32k`, `dynamic_code`, `non_microsoft_binaries`) and
`process::cpu_cycles`. Tests: `cargo test -p rsm-sys --test gpu` (those that need a real GPU are skipped, saying so).
Measurements: `cargo run --release -p rsm-sys --example medir_gpu -- [video.mp4]`.

Measurement machine: Windows 11, NVIDIA GeForce RTX 2060 (driver 32.0.16.2147), Core i5-12600KF, 1920×1080 monitor at
60 Hz. Only one vendor has been tested: AMD and Intel are still to be measured (section 3.4).

## 1. Summary

- **Direct3D needs win32k.** Without win32k system calls no device can be created, not even WARP (`E_UNEXPECTED`):
  Direct3D reaches the graphics kernel (`dxgkrnl`) through `NtGdiDdDDI*` calls, which belong to win32k. It is the only
  renderer restriction that has to be lifted, plus `registryRead` (without it the system cannot find the driver:
  `DXGI_ERROR_UNSUPPORTED`).
- **Everything else is kept**, even with the NVIDIA driver loaded and decoding: less-privileged AppContainer (LPAC),
  restricted token, low integrity, Microsoft-signed binaries only (the NVIDIA driver loads anyway, probably because its
  WHQL signature is issued by Microsoft), no dynamic code, no child processes, a job without clipboard, no network and
  no user files.
- `d3dcompiler_47.dll` compiles HLSL even with the full renderer sandbox.
- The isolated process shares with the browser textures (NT handle) and composition surfaces (DirectComposition
  handle) that the browser displays **without creating a Direct3D device**: the driver never enters the privileged
  process.
- Measured gain: decoding 1080p H.264 goes from 11.7 to 0.7 ms of CPU per video frame (from 35 % to 2 % of a core at
  30 fps); full-screen presentation, from 2.3-2.9 ms (GDI) to 0.5-0.65 ms if the image is already on the GPU. The 37 %
  of the reference video would drop, by estimate, to 10-15 % (section 4).
- What it does **not** fix: slow page loads and buttons that are slow to respond come from style, layout, scripts and
  CPU rasterization, not from presentation. The GPU only helps there once rasterization also moves to the GPU, which is
  a separate project (section 6).

## 2. GPU process design

### 2.1 Processes and channels

```
                      +------------------- browser (no D3D device) ---------------------------+
                      | window, UI, DirectComposition tree (dcomp.dll), launches processes     |
                      +--------^------------------------^-------------------------^-----------+
                     surface   | DComp handle   command, |damage, frames         | H.264 packets
                               |                         |                        | (via the browser)
renderer ---shared memory------+--> GPU process <--------+-------- media process (demuxes, audio)
 (paints on CPU) (read-only)         D3D11 + driver, composes, decodes with DXVA
```

- **One per browser profile**, like Chrome. The browser launches it only if the setting is on (2.6) and only when there
  is something to compose. It is the only process with the driver loaded.
- **Browser ↔ GPU**: the browser is still the one that decides; the GPU process only executes commands and returns
  surfaces. The browser passes it, duplicated read-only, the same shared memory handles it uses today to compose (the
  page of each frame, the UI) and tells it which areas changed. The GPU process uploads only those areas, composes with
  shaders (scaled copy, alpha, NV12→RGB) and presents into a composition surface whose handle the browser places in its
  DirectComposition tree (tested: `SurfaceProducer` / `SurfaceView`).
- **Media ↔ GPU**: hardware-decoded video is decoded *in the GPU process*, as in Chrome. The media process keeps
  demuxing and decoding audio; the H.264 packets go through the browser (which already acts as intermediary) in shared
  memory. That way video frames never leave the GPU and no second process with the driver loaded is needed. A codec
  without hardware support stays in the media process in software, as today.
- **Renderer ↔ GPU**: in phase 2 they do not talk. With WebGL (section 5) the renderer will have its own channel to the
  GPU process, which the browser creates and hands over, like Chrome's.

### 2.2 Commands it accepts (all validated as hostile)

The GPU process distrusts whoever talks to it and whoever talks to it distrusts it: if it is compromised, it can only
lie about pixels. Binary format from `rsm-protocol`, with decoding that validates everything.

| Command | Validation in the GPU process |
|---|---|
| `CreateSurface { id, width, height }` | new id, size ≤ 16,384 and ≤ the per-process GPU memory budget |
| `AttachSharedMemory { id, handle, width, height, stride }` | handle duplicated by the browser; section size ≥ `stride × height` (checked by the mapping); read-only |
| `Damage { surface, rects[] }` | rectangles clipped to the surface; at most 64; otherwise, the whole surface |
| `Compose { surface, layers[] }` | layers with an existing id, finite rectangles within limits, opacity 0..1, ≤ 256 layers |
| `VideoConfigure { player, codec, width, height, avcC }` | codec supported by hardware; size ≤ 8192 and ≤ 8K pixels; `avcC` ≤ 64 KiB |
| `VideoPacket { player, offset, len, pts, key }` | inside the player's shared section; ≤ 16 MiB per player (as today) |
| `Destroy { id }` / `Resize` / `LoseDevice` (test) | existing id belonging to the same client |

| GPU process response | Validation in the browser |
|---|---|
| `SurfaceReady { id, handle }` | an id it asked for; the handle is duplicated from the child and only accepted if `CreateSurfaceFromHandle` takes it |
| `SurfaceFailed { id }` | an id it asked for; it could not be created (no memory, too many): the window stays on GDI. Every `CreateSurface` gets an answer: the ones the window stops waiting for are remembered until it arrives, and with more than 64 unanswered the process is expelled |
| `VideoFrame { player, pts, texture }` | existing player; finite pts; texture opened with `open_shared`, which requires BGRA or NV12, a single mip level and an allowed size |
| `DeviceLost { reason }` / `Stats` | informational only |

Common rules: identifiers handed out by the creator (never pointers or table indices), limits in constants, no
allocation size dictated by the message, a GPU memory budget per client (textures counted in bytes) and bounded rate
(a client's commands are processed in order, with a fixed-size queue).

### 2.3 Shared textures and surfaces

- **NT handles.** `create_shared_texture` creates the texture with `SHARED | SHARED_NTHANDLE` and its handle with the
  token's default DACL (in the isolated child, the one set by the sandbox). The receiver duplicates it from the other
  process (`receive_shared_handle`, just like shared memory today but in the opposite direction) and opens it with
  `open_shared`, which rejects it unless it is a 2D BGRA texture with a single mip level and an allowed size. A foreign
  value only gives the browser a handle to something the child already had, and `OpenSharedResource1` rejects it
  (tested with a memory section).
- **Synchronization.** The prototype uses `Flush` and synchronous readback. In phase 2: keyed mutex
  (`IDXGIKeyedMutex`) or shared fences (`ID3D11Fence`, Windows 10) so as not to read a half-written texture.
- **Composition surfaces.** The GPU process creates a surface handle (`DCompositionCreateSurfaceHandle`) and a swap
  chain on top of it (`IDXGIFactoryMedia`); the browser duplicates it and sets it as the content of a visual with a
  DirectComposition device *without* a Direct3D device. Tested from an isolated child to the parent, checking the color
  in the window capture.
- **Video.** DXVA video frames are NV12 textures in the GPU process, which composes them itself. Later on, a dedicated
  visual with a decode swap chain (`CreateDecodeSwapChainForCompositionSurfaceHandle`) lets DWM use a hardware overlay
  plane.

### 2.4 Fallback to software

- **It does not start, or the device is not created** (no GPU, blocklisted driver, software adapter): everything keeps
  working as today (GDI and software decoding). WARP is **not** used as an alternative: it uses more CPU than GDI.
- **It starts slowly**: as long as the process is alive and using CPU it does not count as a crash (with the machine
  saturated or an antivirus scanning the binary it can take minutes). If nothing progresses in 15 s (neither messages
  nor CPU time), or it spends 60 s of its own CPU without finishing, then it does count. The cap is CPU time and not
  wall clock: with other processes keeping the CPU and GPU busy, one startup took more than 3 minutes with about 5 s of
  CPU. If it dies at birth, without ever saying hello (the system could not load it, 0xC0000142), it is relaunched up to
  3 times without counting it. Meanwhile, GDI.
- **It hangs**: the browser sends it a heartbeat every second; with no answer in 10 s (like Chrome's watchdog: on a
  saturated machine a healthy process can take seconds to get scheduled, and every false crash brings the GPU closer to
  being disabled) it kills and relaunches it. The UI does not wait for that deadline: each frame waits at most 300 ms to
  be uploaded, and otherwise the window falls back to GDI immediately with the image it has in shared memory (the page
  never stops being painted on the CPU, so there is nothing to recover). DXVA players switch to software from the last
  keyframe.
- **It crashes or loses the device** (`removed_reason`, driver reset): it is relaunched. Three crashes within 5 min
  disable the GPU until the browser restarts, as in Chrome.
- **Driver blocklist**, our own and minimal (vendor, device, version), checked before launching: it starts empty and is
  filled with whatever fails in tests and for users.

### 2.5 Proposed isolation profile

Measured with real children (`gpu_sandbox_matrix`): each row starts from the "strict" media profile and changes one
thing. Each child creates a hardware device and a WARP one, compiles HLSL, draws and reads back the result, shares a
texture and a surface with the parent, creates a DirectComposition device and decodes an H.264 stream with DXVA. In
**every** row it was also checked: no network (not even loopback), no reading or listing of user files and no process
creation.

| Profile | GPU device | WARP | Compile HLSL | Draw | DComp | DXVA | Texture to parent | Surface to parent | What fails |
|---|---|---|---|---|---|---|---|---|---|
| Renderer (fully locked down) | no | no | **yes** | no | no | no | - | - | `E_UNEXPECTED` when creating the device |
| Strict media (renderer + `registryRead`) | no | no | yes | no | no | no | - | - | same |
| + non-Microsoft binaries | no | no | yes | no | no | no | - | - | same |
| + dynamic code | no | no | yes | no | no | no | - | - | same |
| + regular AppContainer (no LPAC) | no | no | yes | no | no | no | - | - | same |
| + unrestricted token | no | no | yes | no | no | no | - | - | same (and it reads the user's registry) |
| Everything relaxed except win32k | no | no | yes | no | no | no | - | - | same |
| **Proposed: strict media + win32k** | **yes** | **yes** | **yes** | **yes** | **yes** | **yes** | **yes** | **yes** | nothing |
| Renderer + win32k (no `registryRead`) | no | yes | yes | WARP | no | no | - | - | `DXGI_ERROR_UNSUPPORTED`: cannot find the driver |
| Everything relaxed | yes | yes | yes | yes | yes | yes | yes | yes | nothing (and it reads the user's registry) |

Restriction by restriction, for the GPU process:

| Renderer restriction | Compatible? | What fails without relaxing it |
|---|---|---|
| No win32k | **No** | No device, not even WARP; no DirectComposition or DXVA either |
| AppContainer without capabilities | **No**: `registryRead` is required | The driver cannot be located; only WARP |
| LPAC (less privileged) | Yes | — |
| Restricted token | Yes | — |
| Microsoft binaries only | Yes with NVIDIA (WHQL); AMD and Intel not measured | — |
| No dynamic code | Yes with NVIDIA; AMD and Intel not measured | — |
| No child processes, job (1 process, memory, no foreign UI) | Yes; the clipboard stays blocked even though `user32` is loaded | — |

Proposed profile, `RSmium.Gpu`: **the "strict" media profile plus win32k**. Compared with the renderer it relaxes exactly
two things: `registryRead` (the same as media) and win32k calls. It keeps: LPAC, restricted token with low integrity,
Microsoft binaries only, no dynamic code, no child processes, a job with one process, a memory limit and UI restrictions
(no clipboard, no handles to foreign windows), no network, no user files, no user registry.

What is lost by allowing win32k, and why it is accepted: it is the kernel attack surface most used to escape sandboxes;
that is why the renderer blocks it and will keep blocking it. The GPU process, on the other hand, runs no JavaScript
and parses no HTML: it only receives validated commands, already rasterized pixels and video packets. Besides, the
vendor's driver processes whatever it is sent in kernel mode, so its attack surface is inherited anyway. Chrome
accepts the same (its GPU process does not block win32k). A possible mitigation later on: the win32k system call filter
(`ProcessSystemCallFilterPolicy`), which is undocumented; it is not proposed for now.

If on another machine the driver does not load with "Microsoft binaries only" or "no dynamic code", the device is not
created and everything falls back to software (2.4); **it is never relaxed automatically**. If that were needed for AMD
or Intel, it would be a separate decision, measured and per vendor.

### 2.6 User setting

"Use hardware acceleration when available", in Settings > System, like Chrome. A change takes effect when the browser
restarts (Chrome does the same; avoiding a live switch keeps the fallback to software simpler). With no GPU, with the
GPU on the blocklist or after three crashes, the setting shows as on but with a "not available" note.

**Recommended default: on**, if the user accepts the profile in 2.5.

| | On | Off |
|---|---|---|
| CPU with 1080p video | ~10-15 % of a core (estimated) | 37 % (measured) |
| Battery, noise and heat | better | worse |
| WebGL (once it exists) | possible | no (like Chrome without GPU: `getContext` returns null) |
| Processes with win32k | +1 (the GPU one) | no isolated one |
| Vendor code | loaded into an isolated process | never |
| Driver failures | hangs and restarts of the GPU process, with fallback to software | not applicable |

In favor: the proposed profile keeps everything except win32k, the browser does not load the driver, the renderer does
not change and video is the most common source of CPU use. Against: one more process with access to win32k and the
driver, and depending on the quality of each driver.

### 2.7 Video through DXVA (done)

```
media process (demuxes, audio, decides when each video frame is due)
   --FromMedia::GpuOpen / GpuPacket (Annex B)--> browser --ToGpu::VideoOpen / VideoPacket--> GPU process
   <--ToMedia::GpuFrame { frame, time }--        browser <--FromGpu::VideoFrame--           (decodes and stores)
   --FromMedia::GpuShow { frame }--> browser: composes that video frame beneath the window (ToGpu::Present, videos)
```

- The media process player (`media/player.rs`) keeps the same logic: only its decoder changes, which can be local or
  remote (`media/remote.rs`). The remote one sends the samples and receives video frame numbers; the pixels stay on the
  GPU (GPU-to-GPU copy into a texture of its own and NV12-to-RGB conversion with a shader when composing).
- Decoding happens on the GPU only while some normal window is presented through it (otherwise nobody could compose
  those video frames). When one appears, the videos already playing move to the GPU at their next keyframe
  (`ToMedia::GpuReady`); when it disappears, or if the GPU process fails, hangs or stops delivering video frames for
  3 s, the player continues in software from the next keyframe (`ToMedia::GpuLost`) or, if there is none ahead (videos
  with a single keyframe), from the one before the current position, decoding without displaying up to that point.
  Its GPU frames are gone, so on leaving the GPU the browser also seeks to the current position, unseen by the page,
  paused or playing: the clock waits until that picture is there. A playing video in a background tab, or one
  the browser takes off the GPU while it is healthy (out of view, inside a layer), keeps its sound unbroken instead. A paused
  player with a full queue notices the loss on its own. The GPU process keeps every frame the player may still show
  (samples in flight, frames already collected and the one on screen).
- Incognito does not decode on the GPU: it has its own GPU process, which only presents.
- When the video is inside a transform or a layer (opacity, filters), in a background tab or out of view, the renderer
  draws it from the shared video frame memory or nobody sees it: the browser switches it to software
  (`MediaHub::reconcile`, with a 2 s margin between switches) and returns it to the GPU once it composes it itself again.

- **Reading video frames.** WebGL (`texImage2D(video)`) and CPU readers (`drawImage`, `createImageBitmap`) request the
  video frame with `rsm_webgl::gl::remote::Request::VideoTexture`/`VideoPixels` over the WebGL channel; the browser
  checks that the player belongs to the page and passes `VideoTextureAt`/`VideoPixelsAt` (stream and video frame) to
  the GPU process, which draws the video frame into the WebGL texture (`Compositor::draw_video`, only in views on the
  same device) or reads it back with bounds (`Videos::frame_for_read`: the requested one or the closest one still
  available, into a destination texture that is reused). The page only asks if the browser told it that this video is
  on the GPU (`MediaEvent::Decoder`); with software video there is no round trip. Readbacks go only through their own
  context (`VIDEO_PIXELS_CTX`) and there is at most one in flight per page; whatever waits for the GPU process to start
  is kept unresolved and resolved on retry.

### 2.8 Hardware HEVC (done)

Like Chrome on Windows: HEVC is only played if the GPU decodes it. No Media Foundation decoder is involved (the HEVC one
is a paid extension); the GPU process talks directly to `ID3D11VideoDecoder`:

- `rsm-media::hevc` (safe Rust, nothing from the system): NAL units, VPS/SPS/PPS, slice headers, POC, short- and
  long-term reference picture sets, DPB, output in presentation order, surfaces, RASL pictures after a seek and the DXVA
  structures (`DXVA_PicParams_HEVC`, quantization matrices and short slices) written byte by byte. Everything bounded;
  tested with a synthetic stream with B pictures and with 3000 rounds of mutated input and 2000 of garbage, without
  panics.
- `rsm-sys::gpu::HwDecoder`: creates the decoder (HEVC Main and Main 10 profiles, NV12 or P010; Main 10 not tested with
  a real video: the GPU encoder used in the tests only produces 8 bits), its surfaces, and passes it those bytes;
  `Device::supports_hw_codec` says whether the adapter can do it.
- The GPU process uses it with `VIDEO_CODEC_HEVC` through the same entry point as H.264
  (`gpu::video::open_decoder`). The media process demuxes the MP4 with Windows (which delivers HEVC with start codes even
  when no decoder is installed) and never decodes it: if there is no GPU, the element reports "unsupported source". An
  HEVC video stays on the GPU even if the window drops to GDI for a moment; if the GPU process crashes, it errors out
  (there is nothing to fall back to).
- Tests: `crates/browser/tests/hevc.rs` (40 video frames produced by the GPU's HEVC encoder, each with a different gray:
  all of them are decoded, in order and with their gray; and 12 rounds of mutated samples without the driver crashing)
  and `hevc_plays_only_on_gpu` in `crates/browser/tests/gpu.rs` (end to end, and `canPlayType` tells the truth with and
  without GPU).
- Measurement (1080p30 at 8.6 Mb/s, same method as 4.4): RSmium 16.5 / 15.4 / 18.2 / 14.6 % of a core (median 16.0;
  most of it is the media process: demuxing, audio and passing the samples) versus headless Chrome with acceleration
  17.2 / 13.6 / 18.7 (median 17.2). With no tools to check it, there is no evidence that headless Chrome actually
  decoded the HEVC; its usage is the same as with H.264.
- Color: the matrix and the range come from the SPS VUI (`rsm_media::hevc::VuiColor`: BT.709 and SMPTE 240M, BT.601,
  BT.2020; full range too) and travel with each frame (`FromGpu::VideoFrame`) to the NV12 to RGB shader. With no VUI, or
  with a matrix that is not composited (GBR, YCgCo), as Chrome does: BT.709 in high definition and BT.601 otherwise.
  H.264 takes them from Media Foundation (`MF_MT_YUV_MATRIX` and `MF_MT_VIDEO_NOMINAL_RANGE`, which its decoder gets
  from the same VUI), with the same rule if they are missing.
- Pending: HEVC in Media Source Extensions and range extensions (4:2:2, 4:4:4, 12 bits).

**VP9 (Media Source Extensions)**, following the same path as HEVC:

1. GPU process: `open_decoder` with `VIDEO_CODEC_VP9` creates an `Own` with the `rsm-media::vp9` parser, which gives the
   same events as the HEVC one (configure, decode, output). `FromGpu::Info` carries `dxva_vp9` and `dxva_vp9_10`, the
   largest size the driver accepts (`Device::hw_codec_max`), or (0, 0).
2. Media process: `Source::gpu_config` gives `VIDEO_CODEC_VP9` and the track size. If the GPU cannot, the local decoder
   is our own VP9 (`media/soft.rs`) up to 1080p; above that, as with HEVC, only the GPU (`gpu_only`).
3. Browser: `MediaHub::renderer_formats` adds `mse-vp9:WxH` to the formats of each profile's renderers (each profile
   uses its own GPU process), and the application announces them again when what the GPU process decodes changes.

## 3. Prototype tests

`cargo test -p rsm-sys --test gpu`:

| Test | What it checks |
|---|---|
| `warp_draws_with_system_compiler` | WARP + `d3dcompiler_47`: compiles, creates shaders, draws and reads back the exact result |
| `hardware_draws_with_system_compiler` | the same on the real GPU (skipped without one) |
| `compiler_rejects_bad_input` | compiler errors, entry point, source size, garbage bytecode, out-of-bounds textures |
| `shared_texture_crosses_devices` | texture with an NT handle from one device to another; a handle that is not a texture is rejected |
| `presents_texture_in_own_window` | composition swap chain in a window of its own (without activating it); the capture shows the texture |
| `surface_handle_shows_foreign_drawing` | composition surface drawn by one side and displayed by the other, with no D3D on the displaying side |
| `dxva_decodes_like_software` | same number of video frames and same image as in software; the video frames are on the GPU |
| `gpu_sandbox_matrix` | the table in 2.5, with all the isolation checks |

A bug found while decoding through DXVA: the decoder delivers its samples from a fixed pool of surfaces, and
`VideoFrame` kept them in the store of its own samples instead of returning them; after a few video frames the decoder
ran out of surfaces and stopped accepting input. Now only our own samples are reused (fix in `media::mf`, which also
applies to the software path). Also, locking (`Lock`) a DXGI buffer hangs: `with_data` refuses it and `read_back_gpu`
copies the texture.

## 4. Measurements

`medir_gpu` in release. CPU is counted in cycles of the whole process (`QueryProcessCycleTime`, exact; clock-tick time
is useless for 1 ms workloads), including the driver's threads, and does not include what DWM spends. Three runs; the
machine had other busy processes, hence the spread.

### 4.1 Presenting 1920×1080, 240 frames at the monitor's rate (ms of CPU per frame)

| Path | Run 1 | Run 2 | Run 3 |
|---|---|---|---|
| GDI: copy into the DIB + `BitBlt` (current path, full screen) | 2.55 | 2.29 | 2.92 |
| DirectComposition: upload 8 MB from the CPU + present | 1.67 | 1.73 | 2.22 |
| DirectComposition: texture already on the GPU (copy) + present | 0.49 | 0.51 | 0.58 |
| DirectComposition: compose with a shader + present | 0.66 | 0.61 | 0.64 |
| Just waiting for the refresh (baseline) | 0.03 | 0.02 | 0.02 |

Uploading from the CPU barely beats GDI: the cost is moving 8 MB. The gain lies in not moving them (video already on the
GPU) and in uploading only what changes. With GDI, moreover, DWM presumably uploads the window surface again, a cost
not measured here.

### 4.2 Decoding 1080p30 H.264 (ms of CPU per video frame, without copying the video frames)

Generated 10 s video, 300 video frames, with motion and noise (it came out at 21 Mb/s, heavier than the reference video
in `docs/estado/medios.md`, at 8 Mb/s):

| | Run 1 | Run 2 | Run 3 | % of a core at 30 fps |
|---|---|---|---|---|
| Software (Media Foundation, 4 threads) | 11.69 | 11.62 | 12.57 | 35-38 % |
| DXVA (RTX 2060) | 0.75 | 0.79 | 0.66 | 2.0-2.4 % |

### 4.3 Estimate with the reference video (37 % today)

Today: decoding 27 points (about 14 for the decoder and the rest for demuxing, audio and copying each video frame into
shared memory) and the browser 10 (converting NV12 to BGRA and copying 8 MB through GDI). With the GPU: the decoder goes
down to 1-2 points and the video frame copy disappears; demuxing and audio remain (about 8-10); the browser goes from 10
to 1-2 (only commands and DWM composition, now outside our process). Estimated total: **10-15 % of a core**, versus the
20 % of Chrome with acceleration. It will be measured for real in phase 2.

### 4.4 Measured with the browser: 1080p30 H.264 at 8.6 Mb/s

Video generated by `medios_prueba` (`cargo run --release -p rsmium --example medios_prueba -- v.mp4 <puerto> 1920 1080
30 10`), looping and muted, 1600×900 window in test mode. CPU of all browser processes over 20 s, with playback already
running, in % of a core (`GetProcessTimes`); DWM not included. Three interleaved runs, in the same session and with the
machine loaded by other processes (which is why software comes out above the 37 % in `docs/estado/medios.md`):

| | Run 1 | Run 2 | Run 3 | **Median** | Typical breakdown |
|---|---|---|---|---|---|
| RSmium in software (`--sin-gpu`) | 47.7 | 50.1 | 36.8 | **47.7** | media 37, browser 10 |
| RSmium with GPU | 16.5 | 14.1 | 12.8 | **14.1** | media 8, GPU 4-5, browser 1.5 |
| Headless Chrome with acceleration | 17.9 | 15.9 | 10.5 | **15.9** | GPU 4-7, browser 3-6, rest 3-4 |

With the GPU, ~28-29 video frames per second were decoded, all of them in the GPU process (counters from
`gpu <archivo>` in test mode), and no dialog appeared. What remains in the media process is demuxing, audio and copying
each compressed sample to the channel. Headless Chrome does not present on screen, so the comparison favors it
somewhat.

### 4.5 Slow device creation: a driver DLL that the sandbox rejects

Measured on an RTX 2060 (driver 32.0.16.2147, Windows 11 with memory integrity on). A normal process creates the
device in well under a second to a few seconds; the sandboxed GPU process sometimes took **40 to 400 s**, also with the
machine nearly idle. A page stayed blank (or blocked in its first WebGL query) all that time.

**Cause.** While creating the device, the NVIDIA user mode driver (`nvwgf2umx.dll`) calls `LoadLibraryExW` with the
full path `System32\nvspcap64.dll` (its screen capture hook), twice per device. That file is signed by NVIDIA only, so
the "Microsoft signed binaries only" mitigation rejects it, and **the rejection itself is what takes long**: it is not
cached, and each attempt costs 0.3 to 0.5 s typically, 2 to 3 s under load and sometimes minutes. Code Integrity
logs event 3033 for each attempt. Measured with interleaved runs (same moment, same load):

| 21 triples, device creation | median | p90 | max |
|---|---|---|---|
| normal process (the DLL loads) | 4.4 s | 5.6 s | 5.9 s |
| sandboxed | 5.9 s | 90 s | 174 s |
| sandboxed, that one load answered "not found" | 3.5 s | 4.1 s | 4.4 s |

With the final code, on a machine loaded by other builds:

| 20 triples, device creation | median | p90 | max | rejected loads |
|---|---|---|---|---|
| normal process | 6.9 s | 17 s | 20 s | 0 |
| sandboxed, without the rule | 14 s | 291 s | 407 s | 40 |
| sandboxed, with the rule | 5.2 s | 14 s | 18 s | 0 |

Removing one restriction at a time (LPAC, restricted token, AppContainer, capabilities, job, dynamic code, each other
mitigation), only removing the signature mitigation changes anything. The low integrity level was not removed on its own.

**Fix.** Before creating the device, the GPU process calls `rsm_sys::gpu::refuse_library_load`: the `LoadLibrary*`
entries of `nvwgf2umx.dll`'s import table are redirected, and for that exact full path only the answer is "module not
found". The outcome is the same as before (the DLL never enters) and nothing of the isolation is relaxed. If the driver
stops matching (another name, imports that are not there), nothing is changed and the behaviour is the old, slow one;
`crates/sys/tests/refuse_load.rs` fails on a machine with an NVIDIA driver if a load is rejected during device creation.

**Not done on purpose.** Chrome applies that mitigation after the GPU process has started, so injected DLLs load. We do
not: they would run inside the process that sees what every page draws, incognito included.

**Unknown.** Why the rejection sometimes takes minutes (catalog lock, disk, antivirus): it would need a system trace
with administrator rights. Other vendors' drivers may ask for DLLs of their own; only NVIDIA was measured. To check a
machine, look for event 3033 naming the browser in `Microsoft-Windows-CodeIntegrity/Operational`.

Ending 80 processes that have a device takes 1.5 s at 85 % load and 22 s with 32 more spinning threads (0.24 s for
processes without one). The end-to-end media tests open one browser per test, so they start the GPU process only in the
tests that check which route a video takes.

## 5. WebGL

### 5.1 Architecture

Like Chrome with ANGLE, without ANGLE: the renderer implements the WebGL API (state, argument validation and GL errors)
and serializes the calls into a command buffer in shared memory; the GPU process validates them again and executes them
on Direct3D 11.

- **Shaders**: our own GLSL ES to HLSL translator, in safe Rust and **in the GPU process** (the renderer runs it too, to
  report errors to the page without a round trip, but the GPU process does not trust its result). It parses, validates
  against the WebGL specification (loop and index limits in WebGL 1, reserved identifiers, array sizes, nesting depth,
  no recursion) and emits shader model 4/5 HLSL with bounds checks on array accesses. It is compiled by the system's
  `d3dcompiler_47.dll` (measured: it works even with the renderer sandbox).
- **Resources**: buffers and textures are always created zero-initialized (no foreign video memory leaks); size and
  count limits are set per context and per process; `drawElements` validates the index range against the bound
  buffers (with a range cache, like Chrome); `readPixels` and `texImage2D` validate sizes and formats.
- **Lost context**: a shader that takes too long triggers a GPU reset (TDR); the GPU process sees it as a lost device,
  every context receives `webglcontextlost` and, like Chrome, the origin that caused it gets no context again in that
  session after repeated offenses.
- **Cross origin**: tainted images, videos and canvases cannot be uploaded as textures (`SecurityError`). No timing
  extensions (`EXT_disjoint_timer_query`), so as not to provide precise clocks.

### 5.2 Scope

- **WebGL 1** (OpenGL ES 2.0, GLSL ES 1.00) with the usual extensions: `ANGLE_instanced_arrays`,
  `OES_vertex_array_object`, `OES_standard_derivatives`, `OES_element_index_uint`, `OES_texture_float`/`half_float`
  (+`_linear`), `WEBGL_depth_texture`, `EXT_texture_filter_anisotropic`, `WEBGL_compressed_texture_s3tc`,
  `WEBGL_lose_context`, `EXT_blend_minmax`, `EXT_shader_texture_lod`, `WEBGL_draw_buffers`.
- **WebGL 2** (OpenGL ES 3.0, GLSL ES 3.00) afterwards: uniform buffers, multiple render targets, 3D and array
  textures, integer textures, sampler objects, `transformFeedback`, occlusion queries, `fenceSync`, `texStorage`,
  `blitFramebuffer`, multisampling.
- **Out**: WebGPU, `OffscreenCanvas` in workers in a first version, and `EXT_disjoint_timer_query`.
- Conformance: the Khronos suite (WebGL CTS) as the yardstick, like html5lib for the parser.

### 5.3 Estimated size

| Piece | Lines of Rust |
|---|---|
| GLSL ES 1.00 → HLSL translator (lexer, preprocessor, parsing, validation, emission) | 12-16 k |
| GLSL ES 3.00 additions | 5-8 k |
| Command buffer, validation and GL state in the GPU process (WebGL 1) | 8-12 k |
| Same for WebGL 2 | 6-10 k |
| Bindings and validation in the renderer (`WebGLRenderingContext`, `WebGL2RenderingContext`) | 6-9 k |
| Tests and adaptation to the CTS | 4-6 k |
| **WebGL 1** | **30-43 k** |
| **WebGL 2 on top** | **15-24 k** |

### 5.4 Connection to the GPU process (done)

```
renderer --ToBrowser::Gl {page, doc, ctx} (300)--> browser (rsm-host: graphics/webgl.rs) --ToGpu::GlCommands {context}-->
GPU process: one rsm_webgl_gpu::Server per context, on the same device and the same thread as composition
<--FromGpu::GlReply {context}-- browser --ToRenderer::Gl {ctx} (300)--> renderer reader thread --> the waiting call
```

- Message contents: `rsm_webgl::gl::remote` (requests: a chunk of commands, pixel readback in strips, a strip of the
  frame, reset; responses: `Ok`, `Lost`, pixels, `NoPixels`, `Rejected`). Each message fits in `MAX_GL_COMMANDS`; the
  command stream may be split at any byte and the GPU process reassembles it with a limit.
- The browser hands out the GPU process context numbers (the page never sees them), limits contexts to 16 per page
  (the GPU process, 256 in total) and does not look inside the messages. `ToBrowser::Gl` with `ctx` 0 and no data asks
  whether WebGL is available: with the GPU disabled, with no device or after three crashes, the answer is no and the
  WebGL interfaces do not exist in the page.
- There is never an endless wait: with no GPU process (or if it dies with contexts open) the browser answers `Lost` and
  the page receives `webglcontextlost`; while the process is starting (incognito, relaunch) messages wait in the browser,
  in a bounded queue (`MAX_WAITING`, and per renderer), for as long as the startup takes: it has no wall-clock cap, only
  the progress and CPU cap of the startup itself (see "It starts slowly"), and if it fails the answer is `Lost`. The
  startup runs on its own thread: the UI thread never waits for it, only the renderer that made the call. The renderer
  waits for each response with no wall-clock deadline; if the channel to the browser is cut, its waits end at once, and it
  also stops waiting as soon as its page closes or loads another document (the reader thread sees that, not the main
  one, which is the one waiting). The browser answers `Lost` to what was waiting for a page that is already closed: a
  renderer's requests go one at a time, so such a wait left all of its pages without WebGL.
- `Rejected` (malformed commands or commands that fail GL state validation): the renderer is lying and the browser
  expels it. A response for a context that was never opened makes the browser treat the GPU process as broken.
- Incognito uses its own GPU process. A context from the process before a crash is not reused: the page loses it and,
  if it cancels the event, restores it in the new one.
- Memory: 1 GiB of buffers, textures and renderbuffers per context (`MAX_CONTEXT_BYTES`), 16 contexts per page and the
  GPU process memory limit.
- Memory: the default framebuffers and the presented layer images of all the contexts in the process share a budget of
  2 GiB (`rsm_webgl_gpu::Budget`): the default framebuffer always counts; if the presented image does not fit,
  `Snapshot` answers `NoPixels` and the canvas goes on through the usual readback. **Known limit:** the budget belongs to
  the GPU process, not to each site (the GPU process knows nothing about sites): a site with many large canvases (16 per
  page, in several tabs) can use it up, and other sites' canvases lose their layer and go back to the per-frame readback.
  Performance is lost, not content, and no memory goes over the cap.
- On a change of document (the page or a frame), the browser closes the contexts of the previous document in the GPU
  process (`retire_gl`): they stop occupying memory and counting towards the page's 16.
- Video in WebGL: `VideoTexture` (GPU-to-GPU copy of the frame into a texture) is only resolved for a video that is
  same-origin or CORS-approved (`MediaHub::gpu_texture_frame`); for a cross-origin video without CORS (opaque response)
  the browser does not give the frame even if a compromised renderer asks (the page already gets `SecurityError`).
  `VideoPixels` (the pixels for the 2D canvas, which draws them and becomes tainted) does give them, as Chrome does.
  **Known limit of the model, not a hole:** as in Chrome, where ORB lets cross-origin media into the renderer, a
  compromised renderer can reach the pixels of a non-CORS video its page plays (through `VideoPixels`, or directly with
  software video, whose frames it already receives to paint them). What protects the honest page is the tainted canvas.
- **Composition layer (done).** A `<canvas>` element's canvas, with the window presenting through the GPU process, is not
  read back: at the end of each task that drew on it, the renderer sends `Request::Snapshot`, the GPU process copies the
  default framebuffer into a texture owned by the context (what was presented; without `preserveDrawingBuffer` the canvas
  is left cleared), and the page leaves a transparent hole where the canvas goes, as with video: `ToBrowser::VideoLayers`
  also carries `gl: Vec<GlRect>` (the renderer's context number, destination and visible part) and the browser passes it
  on as a `GlLayer` in `ToGpu::Present`, which composites it under the page, flipped. When it forwards a `Snapshot` the
  browser presents again even if the page does not change (`PageEvent::GlFrame`).
  - Opaque (`alpha: false`): taken with alpha 1 (it covers what is below, whatever its texture says).
  - With alpha (`alpha: true`, the usual case in WebGL: three.js, maps, games): like the blended quad of viz in Chrome,
    but without painting the page in two parts. When opening the hole, the recorder looks at what is below in what is
    already recorded (`Recorder::gl_hole`): if it is a solid opaque color (the list's background, or that of the last box
    with an opaque color, without shaped layers or clips, that covers the whole canvas and is in its same scroll space),
    it sends it with the layer (`GlRect.backdrop`, `0xRRGGBBFF`). The GPU process draws that color in the visible area,
    on top of it the canvas blended with premultiplied alpha (or premultiplying it first with `premultipliedAlpha:
    false`; which one is said by the context itself, `Server::layer`, not by the page), and on top the page with its
    hole. What the page paints over the canvas stays on top. If there is no solid color below (a gradient, an image,
    text, a video), the hole is not opened and the canvas is painted into the page as before; it tries again after a
    while that doubles with each consecutive rejection (from 60 to 3840 tasks), because the page can change.
  - Order with video: each canvas says how many of the videos in the list go below it (`after`, in the order the page
    paints them; the browser recounts it among the ones it really sends to the GPU), and the GPU process interleaves the
    quads in that order.
  - Security: the hole is only opened if it fits in what the browser accepts (side of at most 16384 and origin within
    -16384..=32768, `hole_fits`); otherwise the canvas or video is painted into the page, and a hole that leaves that
    range when scrolled is not named. The browser does not pass to the GPU process a destination that, once placed in the
    window, it would not accept either (otherwise it would reject the whole presentation). The renderer only names its
    own context numbers; the browser translates them into the GPU process's only for contexts of that page, of that
    renderer, of the current profile and GPU process and not lost (`GlRoutes::layers`), and clips the visible part to
    that of the page. The GPU process only composites a context of its own, alive and with something presented
    (`Server::layer`), with alpha only over an opaque backdrop, a single-level RGBA8 texture, without multisampling and
    of its own device (`gl_layer_usable`; otherwise the draw fails before clearing anything), and clips to the surface.
  - Without a layer, as before: canvases with alpha with no solid color below, inside a transform, an opacity layer or a
    frame, `OffscreenCanvas`, and the window on GDI. The browser tells the page whether its window presents through the
    GPU (`ToRenderer::GlLayers`); when moving to GDI, or if the hole could not be opened, the canvas leaves the layer at
    once and delivers its image again (`Request::Shown`, what was last presented, in strips). `drawImage` and
    `texImage2D` of a canvas with a layer also read what was presented that way, only when asked for.
  - Lost context: the layer goes away and the canvas is left empty (as in Chrome). A size change changes the layer.
  - Measured (1920x1080 full screen, 60 fps, RTX 2060, median of 3 versus 2 for Chrome; CPU per frame of browser plus
    renderer, and total with the GPU process):

    | Canvas | RSmium before | RSmium with layer | Chrome |
    |---|---|---|---|
    | opaque | (the same readback as with alpha) | 0.93 ms (total 1.98) | 1.78 ms (total 3.83) |
    | with alpha | 16 fps, 55.5 ms (total 74) | 0.80 ms (total 1.80) | 1.37 ms (total 2.9, at 56.5 fps) |
- End-to-end tests: `cargo test -p rsmium --test webgl` (normal and incognito GPU with capture, GPU disabled, a GPU
  process that crashes on receiving WebGL commands, a real three.js page compared with Chrome and
  `opaque_canvas_is_a_gpu_layer`: an opaque canvas as a layer, with capture, copy between frames, size change and context
  loss; `alpha_canvas_is_a_gpu_layer_over_a_solid_backdrop`: with alpha, premultiplied or not, blending over the
  background, a box on top and back to the page over a gradient).


## 6. Phase 2 (done)

| Step | Content | Estimated lines | Status |
|---|---|---|---|
| 1 | `sandbox::gpu_config` and `verify_current_gpu` with the profile in 2.5; GPU process with heartbeat, relaunch and fallback to software | 1.5-2 k | done (2.4, 2.5) |
| 2 | Browser ↔ GPU protocol with full validation (2.2) and hostile-message tests | 1-1.5 k | done |
| 3 | Composition in the GPU process: upload damaged areas, layers, NV12→RGB in a shader; the browser moves from GDI to `SurfaceView` and back to GDI if anything fails | 2.5-3.5 k | done; video layers and WebGL canvas layers, opaque or with alpha over a solid color (5.4) |
| 4 | DXVA video in the GPU process, with packets from the media process and live switching to software | 1.5-2.5 k | done: H.264 (2.7) and HEVC (2.8), with the VUI color matrix |
| 5 | User setting, GPU status page, blocklist | 0.5-1 k | done; the status is shown in Settings (there is no separate page) |
| | **Total** | **7-10 k** | |

Open after phase 2: hardware VP9 (in progress), HEVC in Media Source Extensions, HEVC range extensions, an overlay
plane for full-screen video, a win32k filter for the GPU process, and the layer of a canvas with alpha over something
that is not a solid color (5.4).

Rasterizing pages on the GPU (what would make a complex page paint faster) is not part of phase 2: `rsm-gfx`
rasterizes a screen of dense text in parallel on the CPU in 1.9 ms, and the perceived slowness when loading pages comes
earlier, from style, layout and scripts.
