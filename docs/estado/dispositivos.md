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

## Mandos de juego (`getGamepads`, `Gamepad`)
Con XInput (`rsm-sys`, `gamepad`); `rsm_devices::gamepad` decide quien sabe de ellos y los lee en un hilo.

### Soportado
- `navigator.getGamepads()`, `gamepadconnected` / `gamepaddisconnected`, `Gamepad`, `GamepadButton`,
  `GamepadEvent` y `vibrationActuator` (`dual-rumble`, como mucho 5 s).
- Una pagina no sabe nada de ningun mando hasta que el usuario pulsa un boton (o hunde un gatillo) estando ella a
  la vista; oculta, no se le dice nada ni puede vibrar. Los mandos solo se leen mientras alguna pestana a la vista
  los quiere, y dejan de vibrar al ocultarse.
- `Permissions-Policy: gamepad` (por omision, tambien los marcos de otro origen). Sin permiso, como Chrome.
- El identificador es el de Chrome para XInput, sin numero de serie, y la disposicion es la estandar.

### No soportado
- Mandos que no son XInput (sin DirectInput ni HID), el boton central, `trigger-rumble` y `ongamepad*` en
  objetos que no son la ventana.
- No hay exigencia de contexto seguro, como en Chrome de hoy.

### Pruebas
Con mandos de mentira (`rsm_devices::gamepad::fake`, orden `mando` del modo de prueba). Sin probar con un mando
de verdad.

## Movimiento y orientacion (`DeviceMotionEvent`, `DeviceOrientationEvent`, `Sensor`)
Con `Windows.Devices.Sensors` (`rsm-sys`, `sensors`); `rsm_devices::sensors` decide quien lee que y lo redondea
antes de que salga del navegador.

### Soportado
- `devicemotion`, `deviceorientation`, `deviceorientationabsolute` y sus manejadores en la ventana.
- `Sensor`, `Accelerometer`, `LinearAccelerationSensor`, `GravitySensor`, `Gyroscope`, `OrientationSensor`,
  `AbsoluteOrientationSensor`, `RelativeOrientationSensor` y `SensorErrorEvent`.
- Solo en contextos seguros, con la politica `accelerometer`, `gyroscope` y `magnetometer` (por omision, el propio
  origen), sin aviso, como Chrome.
- Como mucho 60 lecturas por segundo, redondeadas (0,1 m/s^2; 0,1 grados), y solo con la pagina a la vista.
- En un equipo sin el sensor: un suceso con todo nulo, o el error `NotReadableError` en `Sensor`, como Chrome.

### No soportado
- `AmbientLightSensor`, `Magnetometer` y el aviso `compassneedscalibration`.
- En el documento en blanco de un marco no hay sensores.
- `referenceFrame: 'screen'` se admite pero las lecturas son las del aparato.

### Pruebas
Con sensores de mentira (`rsm_devices::sensors::fake`, orden `sensor` del modo de prueba). Sin probar con un equipo
que tenga sensores.
