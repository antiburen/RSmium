# rsm-profile

Perfil del navegador, solo para el broker: carpeta y archivos del perfil cifrados, `localStorage`
particionado, contrasenas y direcciones guardadas (con su importacion CSV y el generador), descargas e
idioma de la interfaz. Salio de `rsmium` (docs/DIVISION-DE-CRATES.md); `rsmium` reexporta cada modulo con
su nombre de siempre (`rsmium::profile`, `rsmium::storage`, `rsmium::passwords`...).

## Dependencias permitidas
`rsm-sys`, `rsm-url`, `rsm-protocol`. Prohibido llegar, ni indirectamente, al renderer, al motor o a la
API web (`prohibido rsm-profile` en `pruebas/capas.txt`): los datos del perfil no se enlazan con codigo
que procese paginas.

## Interfaz publica
`profile`, `storage`, `passwords`, `downloads`, `locale` (los usa `rsmium`).

## Invariantes de seguridad
- Todo salvo los ajustes va cifrado con DPAPI y la escritura es atomica (`src/profile.rs`); en
  incognito no se escribe el perfil.

## Como probarlo
`cargo test -p rsm-profile`; por `rsmium`: `cargo test -p rsmium` (`autofill`...).

## Archivos clave
`src/profile.rs`, `src/storage.rs`, `src/passwords/store.rs`, `src/downloads.rs`, `src/locale.rs`.
