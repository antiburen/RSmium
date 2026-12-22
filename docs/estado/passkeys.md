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
- Cambiar de pestana (o minimizar) no cierra el dialogo de Windows, como en Chrome: una firma que acaba
  entonces se entrega; un alta se rechaza aunque la clave ya exista en el autenticador.
- Las demas extensiones se comprueban como en Chrome y se contestan como con un autenticador que no las
  admite (`prf: {enabled: false}`, `largeBlob: {supported: false}`, `credBlob: false`...).
- Incognito como Chrome: se permite y se pide a Windows el modo privado; con una API anterior a la 4, solo
  llaves externas.

## No soportado
- Mediacion condicional (autocompletado): `isConditionalMediationAvailable()` dice `false`.
- `uiMode: 'immediate'`: se rechaza con `NotAllowedError`, como sin ninguna clave en el equipo.
- Metodos `signal*`, lo que hacen las extensiones distintas de `credProps` (`prf`, `largeBlob`, `appid`...),
  contrasenas y credenciales federadas, y la verificacion de origenes relacionados.
- En el documento en blanco de un marco las peticiones se rechazan.

## Pruebas
Todas con autenticadores de mentira: ninguna abre un dialogo del sistema ni crea credenciales. El del
navegador (`rsm_host::host::passkeys::fake`, detras de `pruebas`) lo usan el modo de prueba y
`crates/browser/tests/passkeys.rs`. El arnes de WPT del motor (`crates/engine/tests/wpt_credentials`) tiene
un autenticador virtual con claves y firmas de verdad, el de `test_driver`, y hace de broker con lo justo de
sus reglas (las de verdad se prueban en `rsm-host`); no carga documentos en marcos, asi que las pruebas con
`iframe` salvo el blanco no acaban. El dialogo de Windows solo se puede probar a mano.
