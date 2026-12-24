//! Lo del perfil que no se pudo leer al arrancar, cuando por fin se lee: el navegador lo pone en su
//! sitio.

use crate::app::tab::View;
use crate::app::{App, ClosedTab, Download};
use crate::host::NetContext;
use crate::profile::{self, DownloadRecord, Profile};
use rsm_url::Url;

/// Carga lo que el contexto de red normal toma del perfil.
pub(crate) fn open_stored(profile: &mut Profile, normal: &NetContext) {
    // Sin los ajustes no se sabe que cookies no debian pasar a esta sesion.
    if profile.settings_unread() {
        normal.client.hold_cookies();
    }
    profile.open_storage(&normal.storage);
}

impl App {
    /// La sesion de antes de la que se restaura, si ya se lee: sus pestanas, en las cerradas desde
    /// el principio.
    pub(crate) fn close_older_session(&mut self) {
        let older = self.s.profile.take_older();
        self.keep_as_closed(&older);
    }

    fn keep_as_closed(&mut self, windows: &[profile::SessionWindow]) {
        for tab in windows.iter().flat_map(|w| &w.tabs) {
            self.s.closed.push(ClosedTab { incognito: false, url: tab.url.clone(), post: false });
        }
    }

    /// Vuelve a intentar lo que falte del perfil (`now`: aunque aun no toque).
    pub(crate) fn reread_profile(&mut self, now: bool) {
        let unknown = self.s.profile.settings_unread();
        let got = self.s.profile.reread(now);
        if got.settings {
            self.apply_saved_settings();
            if unknown {
                self.settings_known();
            }
        }
        let cookies = self.s.normal.client.cookies();
        let goes = |origin: &str| Url::parse(origin).ok().and_then(|u| u.host_str().map(|h| cookies.clears_on_exit(h))) == Some(true);
        self.s.profile.reread_storage(&self.s.normal.storage, now, goes);
        // La sesion anterior ya no se restaura sola: sus pestanas quedan en las cerradas.
        self.keep_as_closed(&got.session);
        if !got.downloads.is_empty() {
            self.adopt_downloads(got.downloads);
        }
        if got.settings {
            for w in &mut self.windows {
                w.redraw();
            }
        }
    }

    /// Ya se saben los ajustes: fuera la barra, y las paginas que se cargaron sin JavaScript se
    /// vuelven a pedir. No las que llegaron de enviar un formulario ni las que tienen algo escrito,
    /// en ellas o en un marco: perderlo es peor que seguir sin JavaScript.
    fn settings_known(&mut self) {
        for w in 0..self.windows.len() {
            self.windows[w].settings_notice = false;
            for t in 0..self.windows[w].tabs.len() {
                let tab = &self.windows[w].tabs[t];
                let untouched = |e: &crate::app::tab::Entry| !e.post && e.state.form.is_none() && e.state.frames.is_empty();
                if tab.page.is_some() && matches!(tab.view, View::Web) && tab.entry().is_some_and(untouched) {
                    self.reload(w, t, false);
                }
            }
        }
    }

    /// Pone en la lista descargas guardadas, delante de las de esta sesion y con numeros que no
    /// choquen con los de ellas.
    fn adopt_downloads(&mut self, mut records: Vec<DownloadRecord>) {
        for r in &mut records {
            r.id = self.s.id();
        }
        let adopted: Vec<Download> = records.iter().map(|r| Download::saved(r.clone())).collect();
        self.s.downloads.splice(0..0, adopted);
        self.s.profile.downloads.splice(0..0, records);
        self.s.profile.dirty_downloads = true;
    }

    /// Lo que se hace al arrancar con los ajustes, para los que han llegado despues.
    fn apply_saved_settings(&mut self) {
        use crate::host::{scripts, storage_access};
        let settings = &self.s.profile.settings;
        let permissions = &settings.permissions;
        let cookies = self.s.normal.client.cookies();
        storage_access::load(permissions, cookies);
        storage_access::apply_third_party(permissions, cookies, false);
        if let Some(incog) = &self.s.incog {
            storage_access::apply_third_party(permissions, incog.client.cookies(), true);
        }
        cookies.set_keep_session(settings.startup == profile::STARTUP_CONTINUE);
        self.s.normal.client.release_cookies();
        self.s.procs.media.set_extensions(scripts::webm_allowed(permissions));
        if !scripts::gpu_enabled(permissions) {
            self.s.procs.gpu.set_enabled(false);
        }
        let languages = crate::locale::navigator_languages(&crate::app::requested_languages());
        self.s.procs.scripts.load(permissions, &languages);
        self.apply_theme(None);
    }
}
