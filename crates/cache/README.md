# rsm-cache

Cache Storage del lado del navegador: caches por particion de almacenamiento (sitio superior y origen, que fija el
navegador), manejadores por cliente, el algoritmo de consulta (URL, metodo y `Vary`), lotes atomicos (`put`, `delete`,
`addAll`), cuotas compartidas con IndexedDB y el relleno de las respuestas opacas.

## Dependencias permitidas
`rsm-sys` (aleatoriedad y HMAC de CNG para el relleno), `rsm-idb` (`tlv`, `Client`, `OriginKey`), `rsm-cache-wire`.
Nunca `rsm-js` ni `rsm-webapi`; y el renderer nunca llega a este crate (`pruebas/capas.txt`).

## Interfaz publica
- `Engine` (`new` en memoria, `with_store` con disco): `handle` (un mensaje de un cliente en su particion),
  `clients_gone`, `clear`, `usage`, `flush`, `dirty`, `memory`, `loaded`, `set_quota`, `set_memory_budget`,
  `set_other_usage` (la cuota compartida).
- `Store` y `DiskStore`: carpeta por particion con indice y cuerpos sellados por el `Cipher` del perfil.
- `Quota`, `Violation`, `Entry`, `matches`, `vary_star` y los limites (`MAX_CACHES`, `MAX_ENTRIES`, `MAX_HANDLES`,
  `MAX_REPLY_BYTES`, `PADDING_RANGE`).

## Invariantes de seguridad
- La particion la pone el navegador. Un manejador solo vale para el cliente que lo abrio y en su particion; si no,
  `Violation` y el navegador expulsa al renderer.
- El cuerpo, las cabeceras, el estado y las URL de una respuesta opaca no se guardan ni vuelven al renderer; cuenta en la
  cuota con un relleno de `[0, PADDING_RANGE)` bytes, HMAC-SHA-256 de la URL con una clave aleatoria por particion
  (fijo por URL: guardar la misma respuesta varias veces no permite promediar).
- Los lotes son atomicos: un fallo (tipo, estado invalido, cuota) deja la cache como estaba.
- Limites de caches, entradas, manejadores y bytes por respuesta de consulta (paginada con `skip`).
- El disco se lee como un mensaje hostil: la particion va dentro del indice y de cada cuerpo y se comprueba; un
  indice o cuerpo que no se lee o no cuadra se trata como ausente; cuerpos huerfanos fuera al cargar.

## Como probarlo
`cargo test -p rsm-cache` (sin procesos: consultas, `Vary`, lotes, cuotas, particiones, manejadores ajenos, opacas,
borrado y mensajes al azar).

## Archivos clave
`src/engine.rs`, `src/query.rs`, `src/store.rs`, `src/persist.rs`.
