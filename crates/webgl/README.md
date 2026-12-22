# rsm-webgl

WebGL without a GPU: GLSL ES compiler (preprocessor, parsing, WebGL validation, linking and translation to HLSL),
GL state with all its validation, the command format and the messages between the renderer and the GPU process.

## Allowed dependencies
None (in tests, `rsm-sys` to compile the HLSL with `d3dcompiler_47`).

## Public interface
- `glsl`: `compile`, `link::link`, `hlsl::emit` and the typed representation (`ir`).
- `gl`: `State::apply` (the same validation at both ends), `cmd` (commands), `remote` (messages for
  `GlCommands`/`GlReply` and for `ToBrowser::Gl`/`ToRenderer::Gl`), `formats` and `consts`.
- `caps`: the limits the page sees, identical on every machine.

## Security invariants
- Hostile input in both directions: no panics, bounded recursion (`glsl::limits`), no allocation dictated by
  an unbounded declared size. The GPU process applies every command again with `State::apply`: if it fails, the
  renderer is lying.
- The generated HLSL clamps every dynamic index and initializes every variable: no out-of-bounds reads and no foreign memory.

## How to test
`cargo test -p rsm-webgl` (with `WEBGL_CTS_GLSL`, the shader cases from the Khronos suite); pixels in
`rsm-webgl-gpu`, the API in `rsm-webapi --test webgl` and end to end in `rsmium --test webgl`.

## Key files
`src/glsl/parse.rs`, `src/glsl/parse/expr.rs`, `src/glsl/hlsl.rs`, `src/glsl/link.rs`, `src/gl/state.rs`,
`src/gl/cmd.rs`, `src/gl/remote.rs`.
