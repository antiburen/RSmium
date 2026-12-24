//! De donde salen los dispositivos del equipo que ven las paginas. En modo de prueba nunca del
//! sistema, que ensenaria avisos suyos y daria la ubicacion del equipo.

use rsm_sys::location::Provider;
use std::sync::Arc;

/// El proveedor de ubicacion: el de Windows; en modo de prueba uno de mentira con `pruebas`, y sin
/// ella ninguno.
pub(crate) fn location(test: bool) -> Option<Arc<dyn Provider>> {
    if !test {
        return rsm_sys::location::system();
    }
    #[cfg(feature = "pruebas")]
    return Some(Arc::new(rsm_devices::location::fake::Fake::default()));
    #[cfg(not(feature = "pruebas"))]
    None
}
