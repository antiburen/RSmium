# Claves de acceso (WebAuthn)

Con la `webauthn.dll` de Windows, como Chrome. Reparto: la API web (`rsm-webapi-credentials`) solo manda el
reto y las opciones; el broker (`rsm_host::host::passkeys`) pone el `clientDataJSON`, comprueba origen, `rp.id`
(con la lista de sufijos publicos), contexto seguro, politica de permisos (`publickey-credentials-get` y
`-create`), foco y gestos, y lleva una sola peticion a la vez; `rsm-sys` (`webauthn`) habla con la DLL en un
hilo propio. Sin DLL (o en modo de prueba sin la caracteristica `pruebas`), `navigator.credentials` no existe.

## Soportado
- `create()` y `get()` con `publicKey`, `AbortSignal`, `timeout` (entre 3 y 10 minutos), `excludeCredentials`,
  `allowCredentials`, `authenticatorSelection`, `attestation` (con `none` se borra la atestacion) y `credProps`.
- `isUserVerifyingPlatformAuthenticatorAvailable()`, `getClientCapabilities()`,
  `parseCreationOptionsFromJSON()`, `parseRequestOptionsFromJSON()` y `toJSON()`.
- Marcos de otro origen con `allow`; el alta en ellos pide un gesto.
- Incognito como Chrome: se permite y se pide a Windows el modo privado; con una API anterior a la 4, solo
  llaves externas.

## No soportado
- Mediacion condicional (autocompletado): `isConditionalMediationAvailable()` dice `false`.
- Metodos `signal*`, extensiones distintas de `credProps` (`prf`, `largeBlob`, `appid`...), contrasenas y
  credenciales federadas, y la verificacion de origenes relacionados.
- En el documento en blanco de un marco las peticiones se rechazan.

## Pruebas
Todas con un autenticador de mentira (`rsm_host::host::passkeys::fake`, detras de `pruebas`): ninguna abre un
dialogo del sistema ni crea credenciales. El dialogo de Windows solo se puede probar a mano.
