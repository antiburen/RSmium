//! Limites de la edicion frente a paginas hostiles. `rsm_engine::limits` los reexporta.

/// Bytes que admite un campo de texto.
pub const MAX_FIELD: usize = 2 << 20;
/// Pasos de deshacer por campo.
pub const MAX_UNDO: usize = 200;
/// Bytes del cuerpo de una peticion (formulario, `fetch`, XHR): el de un `Blob`. Lo que no cabe en
/// un mensaje llega al navegador en trozos (`rsm_protocol::limits::MAX_UPLOAD_BODY`).
pub const MAX_FORM_BODY: usize = 256 << 20;
/// Coincidencias de busqueda.
pub const MAX_MATCHES: usize = 10_000;
/// Bytes de texto que se copian.
pub const MAX_COPY: usize = 4 << 20;
/// Caracteres y elementos sueltos que recorre el cursor en un editable o en la pagina.
pub const MAX_CARET_UNITS: usize = 200_000;
