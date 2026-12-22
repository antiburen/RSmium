//! Claves de acceso (WebAuthn): que autenticador se usa y a que ventana se le deja abrir el
//! dialogo de Windows. Las demas comprobaciones son del broker (`rsm_host::host::passkeys`).

use super::App;
use super::tab::View;
use rsm_protocol::PageId;
use rsm_sys::webauthn::Authenticator;
use std::sync::Arc;

/// El autenticador de Windows. En modo de prueba nunca, que abriria dialogos del sistema: con
/// `pruebas`, uno de mentira; sin ella, ninguno.
pub(super) fn provider(test: bool) -> Option<Arc<dyn Authenticator>> {
    if !test {
        return rsm_sys::webauthn::system();
    }
    #[cfg(feature = "pruebas")]
    return Some(Arc::new(crate::host::passkeys::fake::Fake::default()));
    #[cfg(not(feature = "pruebas"))]
    None
}

impl App {
    /// La pagina de la pestana `t` de la ventana `w` pide el dialogo: solo si es lo que el
    /// usuario esta mirando y no hay nada suyo esperando.
    pub(super) fn passkey_request(&mut self, w: usize, t: usize, page: PageId, token: u64) {
        let win = &self.windows[w];
        let tab = &win.tabs[t];
        let watched = t == win.active && tab.page == Some(page) && matches!(tab.view, View::Web);
        let focused = win.focused || self.s.test;
        let owner = (watched && focused && tab.question().is_none() && !tab.hung && !win.win.is_minimized()).then(|| win.win.passkey_owner());
        self.s.procs.passkey_reply(token, owner);
    }
}
