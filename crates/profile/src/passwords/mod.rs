//! Gestor de contrasenas y autorrelleno de direcciones.
//!
//! Todo vive en el proceso navegador. El renderer anuncia el campo con el foco y lo enviado
//! (`host::autofill` lo valida y le pone el origen que fijo el navegador); las credenciales solo
//! salen hacia el renderer en una orden de relleno tras elegirlas el usuario en la interfaz, y
//! solo para el documento y el origen exactos en que las eligio.
//!
//! - [`store`]: credenciales por origen, «nunca para este sitio», ofertas de guardar o actualizar.
//! - [`generator`]: contrasenas seguras con CNG.
//! - [`csv`]: exportar e importar con el formato de Chrome.
//! - [`clipboard`]: copia que se borra sola.
//! - [`addresses`]: direcciones y datos personales.

pub mod addresses;
pub mod clipboard;
pub mod csv;
pub mod generator;
pub mod store;

pub use store::{Credential, Offer, PasswordStore};
