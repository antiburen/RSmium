# sys

**Resumen:** Ventanas con marco propio, IPC, memoria compartida, sandbox del renderer y de medios, TLS (Schannel), CNG, DPAPI, Media Foundation y WASAPI; esperas de alta resolución; prototipo de Direct3D 11, DirectComposition y DXVA.

El sandbox se comprueba con un proceso hijo real: sin red (tampoco loopback), sin acceso a la carpeta
del usuario, sin crear ni abrir procesos y sin portapapeles; solo IPC y memoria compartida.
La validación de certificados TLS no se puede desactivar; la revocación se comprueba con fallo suave: vale la
respuesta OCSP que adjunta el servidor (la valida Windows) y, si falta o no vale, se pregunta en línea.

Prototipo de GPU (`gpu`, sin usar aún por el navegador): dispositivo Direct3D 11, sombreadores compilados con
`d3dcompiler_47.dll`, texturas y superficies de composición compartidas entre procesos y presentación por
DirectComposition; diseño, tabla de compatibilidad con el sandbox y medidas en `docs/GPU.md`.

No soportado o pendiente:
- Gestos de touchpad de precisión (sin fases ni inercia) y arrastrar y soltar que no sea de archivos.
- Certificados de cliente, pinning y Certificate Transparency.
- La renegociación de TLS 1.2 no está probada contra un servidor real.
- El renderer no recibe las rutas del perfil en su entorno, pero sí la del ejecutable, que puede contener el nombre de usuario si se instala en su carpeta.
- Mica, color de título y bordes solo en Windows 11.
