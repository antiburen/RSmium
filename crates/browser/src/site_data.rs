//! La regla de cookies y datos de cada sitio (bloquear, permitir o borrar al cerrar) y lo que se
//! borra al cerrar.

use crate::app::App;
use crate::host::storage_access as sa;
use rsm_net::cookies::SiteRule;

impl App {
    /// Pone o quita la regla de cookies y datos de `host` en el perfil de la ventana. La del
    /// normal se guarda y la hereda incognito; la de incognito solo vive en su sesion.
    pub(crate) fn set_site_rule(&mut self, incognito: bool, host: &str, rule: Option<SiteRule>) {
        self.s.ctx(incognito).client.cookies().set_site_rule(host, rule);
        if !incognito {
            sa::remember_rule(&mut self.s.profile.settings.permissions, host, rule);
            self.s.profile.dirty_settings = true;
        }
        if rule == Some(SiteRule::Block) {
            // Bloqueado despues de registrar: sus service workers se olvidan.
            let client = self.s.ctx(incognito).client.clone();
            self.s.procs.clear_service_workers(incognito, |_, origin| client.cookies().site_rule(crate::idb::host_of(origin)) == Some(SiteRule::Block));
        }
        // Las paginas congeladas guardan copias de cookies y almacenamiento.
        self.evict_all_bfcache();
        for win in &mut self.windows {
            win.redraw();
        }
    }

    /// El boton de `rule` en la informacion del sitio de la ventana `w`: la pone, o la quita si ya
    /// era la suya.
    pub(crate) fn toggle_site_rule(&mut self, w: usize, rule: SiteRule) {
        let incognito = self.windows[w].incognito;
        let url = self.windows[w].tab().url().filter(|u| matches!(u.scheme(), "http" | "https"));
        if let Some(host) = url.and_then(|u| u.host_str().and_then(rsm_net::cookies::rule_host)) {
            let own = self.s.ctx(incognito).client.cookies().site_rules().into_iter().find(|r| r.0 == host).map(|r| r.1);
            self.set_site_rule(incognito, &host, (own != Some(rule)).then_some(rule));
        }
    }

    /// El ajuste general: los sitios sin regla se borran al cerrar.
    pub(crate) fn set_clear_on_exit(&mut self, on: bool) {
        sa::set_clear_on_exit_setting(&mut self.s.profile.settings.permissions, on);
        self.s.normal.client.cookies().set_clear_by_default(on);
    }

    /// Borra del perfil normal lo que no pasa a la siguiente sesion y lo deja en disco. Se llama
    /// al cerrar la ultima ventana normal, al salir y al arrancar (por si la sesion anterior no
    /// llego a hacerlo); tambien con «continuar donde lo dejaste», como Chrome.
    pub(crate) fn clear_on_exit(&mut self) {
        self.s.procs.clear_on_exit(&self.s.normal);
        if let Some(items) = self.s.normal.storage.take_dirty() {
            self.s.profile.save_storage(items);
        }
        self.s.procs.idb.flush();
        self.s.procs.cache.flush();
        let _ = self.s.normal.client.flush();
    }
}
