# rsm-webgl

WebGL sin GPU: compilador de GLSL ES (preprocesador, analisis, validacion de WebGL, enlace y traduccion a HLSL),
estado de GL con toda su validacion, formato de ordenes y mensajes entre el renderer y el proceso de GPU.

## Dependencias permitidas
Ninguna (en pruebas, `rsm-sys` para compilar el HLSL con `d3dcompiler_47`).

## Interfaz publica
- `glsl`: `compile`, `link::link`, `hlsl::emit` y la representacion tipada (`ir`).
- `gl`: `State::apply` (la misma validacion en los dos extremos), `cmd` (ordenes), `remote` (mensajes de
  `GlCommands`/`GlReply` y de `ToBrowser::Gl`/`ToRenderer::Gl`), `formats` y `consts`.
- `caps`: limites que ve la pagina, iguales en todos los equipos.

## Invariantes de seguridad
- Entrada hostil en los dos sentidos: sin panics, recursion acotada (`glsl::limits`), ninguna reserva dictada por
  un tamano declarado sin limite. El proceso de GPU vuelve a aplicar cada orden con `State::apply`: si falla, el
  renderer miente.
- El HLSL generado acota todo indice dinamico e inicializa toda variable: ninguna lectura fuera ni memoria ajena.

## Como probarlo
`cargo test -p rsm-webgl` (con `WEBGL_CTS_GLSL`, los casos de sombreadores de la suite de Khronos); los pixeles en
`rsm-webgl-gpu`, la API en `rsm-webapi --test webgl` y de extremo a extremo en `rsmium --test webgl`.

## Archivos clave
`src/glsl/parse.rs`, `src/glsl/parse/expr.rs`, `src/glsl/hlsl.rs`, `src/glsl/link.rs`, `src/gl/state.rs`,
`src/gl/cmd.rs`, `src/gl/remote.rs`.
