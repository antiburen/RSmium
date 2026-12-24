# Gestor de contraseñas y autorrelleno

Las contraseñas viven solo en el proceso navegador; en disco van en `contrasenas.bin` del perfil, cifradas con DPAPI (la
clave del usuario de Windows), igual que las direcciones (`direcciones.bin`). El renderer no puede pedirlas: solo anuncia el
campo con el foco (y su papel) y lo que se envía en un formulario con contraseña. El navegador le pone el origen que él fijó
al confirmar el documento, exige una entrada del usuario en los últimos 5 s para ofrecer nada, y solo admite documentos
`https://` de nivel superior o marcos del mismo origen que la pestaña. Una contraseña sale hacia un renderer únicamente en la
orden de relleno que sigue a un clic en la lista que dibuja el navegador, y se comprueba otra vez que el documento y el
origen (esquema, host y puerto) son los mismos. Un mensaje con otro documento o página, o con valores fuera de límites
(1 KiB por valor), expulsa al renderer; hay pruebas con un renderer hostil en `crates/browser/tests/autofill.rs`.

Si `contrasenas.bin` o `direcciones.bin` están y no se pueden leer (tomados por otro programa, o sin descifrar) no se escribe
encima y se vuelve a intentar (de un segundo a un minuto); lo que se guarde mientras tanto va a `<archivo>.entretanto`,
cifrado con la clave de ahora, sirve en los arranques siguientes y se junta con lo de antes al leerlo (manda lo nuevo).
La página dice que lo de antes no se puede leer y enseña lo nuevo. «Borrar todo» sí se cumple sin leerlos. Si tampoco se
puede leer lo de al lado, no se ofrece guardar ni rellenar. Lo que se lee y no se entiende, o no se descifra en tres
arranques de dos días distintos, se aparta (se guardan el primero, en `<archivo>.apartado`, y el último, en
`.apartado-ultimo`) y se avisa por la salida de errores;
borrar una contraseña o una dirección borra también lo apartado de ese almacén.

- Detección en el motor (`rsm-engine::autofill`), como Chrome: `autocomplete` (`username`, `current-password`,
  `new-password`, de direcciones) y, si falta, la posición y el número de campos de contraseña y el nombre, `id`,
  `placeholder` y `aria-label`. Formularios de entrada, registro (contraseña nueva con confirmación) y cambio de contraseña;
  envíos del usuario y de scripts (`submit()`, `requestSubmit()`).
- Burbuja «¿Guardar contraseña?» (Guardar, Nunca, Ahora no) y «¿Actualizar contraseña?» cuando cambia la de un usuario
  guardado o en un formulario de cambio. Sugerencias al enfocar un campo, por origen exacto; nada se rellena al cargar.
- Generador (15 caracteres con CNG, sin caracteres ambiguos) en los campos `new-password`; rellena también la confirmación.
- `rsm://contrasenas/`: lista, búsqueda, mostrar, copiar, editar, borrar, «nunca para este sitio», exportar e importar CSV
  (formato de Chrome; https solamente; celdas con aspecto de fórmula escapadas). Mostrar, copiar, editar y exportar piden
  antes la contraseña de Windows con `CredUIPromptForWindowsCredentialsW` limitado al usuario actual y la comprueban con
  `LogonUserW`; vale 60 s. La exportación advierte de que el archivo no va cifrado. Lo copiado no entra en el historial
  del portapapeles de Windows ni se sincroniza, y se borra a los 30 s si nadie cambió el portapapeles.
- `rsm://ajustes/direcciones`: nombre, empresa, dirección, ciudad, provincia, código postal, país, correo y teléfono;
  apagado por defecto. Nunca tarjetas de pago (`cc-*` y campos que lo parecen se ignoran). Se respeta `autocomplete=off`
  en direcciones.
- Incógnito: no guarda ni pregunta nada, ni anota usos; solo ofrece lo ya guardado si se activa
  «Ofrecer lo guardado en ventanas de incógnito» (apagado por defecto).
- Modo de prueba: admite `http://` de loopback para el formulario local de `examples/formulario_prueba.rs`, nunca
  muestra el diálogo de Windows (`contrasenas reautenticar si|no` hace sus veces) y no toca el portapapeles.

No soportado o pendiente:
- Inicios de sesión sin envío de formulario (por `fetch` o XHR, comunes en aplicaciones de una página): no se detectan.
- Cuentas que solo usan PIN o Windows Hello: `LogonUserW` no puede comprobarlas y no se muestran las contraseñas (Chrome
  usa Windows Hello; aquí haría falta WinRT).
- La lista de sugerencias no se maneja con el teclado ni se filtra con lo escrito; no hay relleno de un clic en el
  icono de la llave ni aviso de contraseñas filtradas, repetidas o débiles.
- Sin campos de usuario y contraseña en pasos separados (primero el usuario, luego la contraseña en otra página).
- Sin edición de direcciones guardadas (solo añadir y borrar) ni varios países con formatos propios.
- Borrar datos de navegación no ofrece borrar contraseñas (se hace en su página).
