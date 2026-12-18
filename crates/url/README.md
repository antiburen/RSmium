# rsm-url

URL Standard (WHATWG), origenes, sitios (eTLD+1 con la Public Suffix List), IDNA (UTS #46) y
percent-encoding.

## Dependencias permitidas
Ninguna.

## Interfaz publica
- `Url`: analisis con todos los estados, setters de la interfaz URL, resolucion relativa, serializacion.
- `Host`, `Origin`, `Site`, `psl`.
- `UrlSearchParams`, `form_urlencoded`, `percent`.
- `ua`: agente de usuario y version de Chrome que anuncian la red y `navigator` (una sola fuente).

## Invariantes de seguridad
- La entrada es hostil: sin recursion ni reservas dictadas por la entrada.
- El origen y el sitio son la base de la politica de cookies, del aislamiento por sitio y de CORS:
  cualquier cambio en `origin.rs` o `psl.rs` necesita prueba de regresion.

## Como probarlo
`cargo test -p rsm-url`. Con `RSM_WPT_URL_DIR` (datos de WPT de URL) se pasan ademas
`urltestdata` y los setters. No esta en el humo.

## Archivos clave
`src/parser.rs`, `src/url.rs`, `src/host.rs`, `src/origin.rs`, `src/psl.rs`. Tablas generadas:
`src/idna/tables.rs` (por `tools/gen_tables.py`) y `data/public_suffix_list.txt` (datos de terceros).
