# rsm-webapi-perf

Linea de tiempo de rendimiento para scripts: `performance` (marcas, medidas, `timing`), `PerformanceObserver`
y las entradas de navegacion, recursos, tareas largas, pintura, elementos, mayor contenido pintado, saltos de
maquetacion, eventos del usuario y visibilidad. Salio de `rsm-webapi-core` para dejarle sitio: el nucleo lo
llama por sus enganches (`areas.rs`, `perf_*`) y la fachada `rsm-webapi` lo registra y le pasa lo medido
(tareas, eventos y lo que el motor vio pintado).

## Dependencias permitidas
`rsm-js`, `rsm-webapi-host`, `rsm-webapi-core`.

## Interfaz publica
Ninguna para integradores: lo marcado `#[doc(hidden)]` es interno de rsm-webapi.

## Invariantes de seguridad
- Los tiempos salen redondeados a la resolucion del documento (mas fina solo si esta aislado por origen), nunca
  con la del sistema.
- De un recurso de otro origen sin `Timing-Allow-Origin` llegan ya opacos (a 0) desde el navegador, que lo
  comprueba en cada salto: aqui no se decide nada con ellos.
- `navigationId` se deriva del origen de tiempos del documento: no consume aleatorios del anfitrion.
- Todo esta acotado: observadores (`MAX_PERF_OBSERVERS`), recursos pendientes y tamano de los bufferes
  (`resource.rs`), eventos en espera y fuentes de cada salto.

## Como probarlo
Por la fachada y el motor: `cargo test -p rsm-webapi --test perf`, `cargo test -p rsm-engine --test perf` y la
suite `wpt-engine` (`performance-timeline`, `user-timing`, `resource-timing`, `paint-timing`, ...).

## Archivos clave
`src/observer.rs`, `src/timeline.rs`, `src/resource.rs`, `src/kinds.rs`, `src/input.rs`, `src/navigation.rs`.
La recogida de lo pintado esta en `crates/engine/src/perfwatch.rs`.
