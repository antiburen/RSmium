# rsm-webgl-gpu

Ejecutor de las ordenes de WebGL sobre Direct3D 11, en el proceso de GPU: un `Server` por contexto, sobre el
dispositivo de la composicion.

## Dependencias permitidas
`rsm-sys`, `rsm-webgl`.

## Interfaz publica
`Server` (atiende los mensajes de `rsm_webgl::gl::remote`), `Executor` (ordenes ya decodificadas), `ReadBack`, `Lost`.

## Invariantes de seguridad
- Cada orden se decodifica y se vuelve a validar con el estado de GL de `rsm-webgl`; si no pasa, el contexto se
  pierde y la respuesta es `Rejected` (el navegador expulsa al renderer).
- Recursos creados a cero; rangos de vertices e indices validados antes de dibujar; Direct3D solo por
  `rsm_sys::gpu`.

## Como probarlo
`cargo test -p rsm-webgl-gpu` (pixeles sobre WARP, mensajes hostiles, flujo troceado).

## Archivos clave
`src/exec.rs`, `src/server.rs`.
