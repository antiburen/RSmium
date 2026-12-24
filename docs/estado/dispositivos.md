# Dispositivos del equipo

Reparto: la API web (`rsm-webapi-devices`) solo dice lo que quiere el documento; el proceso navegador
(`rsm-host`, con las reglas y el estado en `rsm-devices`) comprueba contexto seguro, documento actual, politica de
permisos y que la pestana se vea, pide el permiso a la interfaz y es el unico que habla con Windows (por `rsm-sys`). Antes del permiso la pagina solo sabe que la API
existe.

## Ubicacion (`navigator.geolocation`)
Con el proveedor de Windows (`Windows.Devices.Geolocation`); ningun servicio de terceros. `rsm-sys`
(`location`) lo lleva en un hilo propio; `rsm_devices::location` lleva las peticiones.

### Soportado
- `getCurrentPosition`, `watchPosition`, `clearWatch`, `enableHighAccuracy`, `timeout`, `maximumAge`, y
  `GeolocationPosition`, `GeolocationCoordinates` y `GeolocationPositionError`.
- Permiso por origen de la pestana, recordado como los demas; en incognito no vale el de la ventana normal.
  Retirarlo corta lo que estaba en marcha.
- Contexto seguro (tambien todo lo que contiene al marco), `Permissions-Policy: geolocation` (por omision solo el
  propio origen; los marcos de otro origen, con `allow`); los marcos aislados (origen opaco), nunca.
- El proveedor solo esta en marcha mientras alguna pestana a la vista tenga una peticion concedida.
- Marca en la barra mientras la pestana activa tiene una peticion concedida sin acabar.

### No soportado
- En el documento en blanco de un marco las peticiones fallan (`POSITION_UNAVAILABLE`).
- Sin marca en las pestanas que no son la activa.
- El elemento HTML `<geolocation>`.

### Pruebas
Con proveedores de mentira (`rsm_devices::location::fake`): ninguna prueba toca el de Windows, que puede
ensenar avisos. De `rsm-sys` solo se comprueba la disposicion de las interfaces contra las cabeceras del SDK.
Sin probar con el equipo real: el aviso de Windows y lo que pasa con la ubicacion apagada en los ajustes.
