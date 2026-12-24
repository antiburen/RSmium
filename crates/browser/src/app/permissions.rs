//! Las preguntas de permiso de cada pestana: la que se ve, las que esperan y las que se deniegan
//! solas. Que decision vale en cada perfil esta en `permission_policy`.

use super::App;
use super::tab::{PermissionPrompt, Tab};
use super::window::Focus;
use crate::permission_policy::{Ask, VisibleDelay, decide, dismissed, quiet_delay, today};
use crate::question_guard::Question;
use rsm_protocol::{ClipboardStatus, PageId, PermissionKind};
use rsm_sys::window::clipboard::Contents;

pub(crate) use crate::permission_policy::{listed, remember, saved};

/// Preguntas de una pestana que esperan detras de la que se ve; las demas se deniegan.
pub const MAX_QUEUED: usize = 4;

impl Tab {
    /// Pone la pregunta a la vista o, si hay otra, a la cola. Si no cabe, la devuelve.
    pub(crate) fn ask_permission(&mut self, p: PermissionPrompt) -> Option<PermissionPrompt> {
        if self.permission.is_none() {
            self.permission = Some(p);
        } else if self.permission_queue.len() < MAX_QUEUED {
            self.permission_queue.push_back(p);
        } else {
            return Some(p);
        }
        None
    }

    /// Algo de lo que pidio la pagina sigue sin respuesta.
    pub(crate) fn awaits_permission(&self) -> bool {
        self.permission.is_some() || !self.permission_queue.is_empty() || !self.quiet_denials.is_empty()
    }

    /// Olvida las preguntas de un documento que se va (su renderer las olvida con el).
    pub(crate) fn drop_permissions(&mut self) {
        self.permission = None;
        self.permission_queue.clear();
        self.quiet_denials.clear();
    }

    /// La pregunta que se contestaria ahora: el dialogo de la pagina o, sin el, la de la barra.
    pub(crate) fn question(&self) -> Option<Question> {
        if let Some(d) = &self.dialog {
            return Some(Question::Dialog(self.id, d.page, d.id, d.kind == rsm_protocol::DialogKind::BeforeUnload));
        }
        if self.hung {
            return None;
        }
        match (&self.permission, &self.download_prompt) {
            (Some(p), _) => Some(Question::Permission(self.id, p.page, p.request)),
            (None, d) => d.as_ref().map(|d| Question::Downloads(self.id, d.origin.clone())),
        }
    }

    /// Saca de la cola las que piden lo mismo que `p`: se contestan a la vez. Las de captura no:
    /// cada respuesta vale solo para el documento que pregunto.
    fn take_same(&mut self, p: &PermissionPrompt) -> Vec<PermissionPrompt> {
        let (same, rest) =
            self.permission_queue.drain(..).partition(|q| q.kind == p.kind && q.origin == p.origin && q.capture.is_none() && p.capture.is_none());
        self.permission_queue = rest;
        same.into()
    }
}

impl App {
    /// La pagina de la pestana `t` pide un permiso: se contesta con lo ya decidido, se pregunta o
    /// espera turno.
    pub(super) fn permission_request(&mut self, w: usize, t: usize, p: PermissionPrompt) {
        let incognito = self.windows[w].incognito;
        match decide(&self.s.profile.settings, &self.s.incog_permissions, incognito, &p.origin, p.kind) {
            Ask::Reply(granted) => self.reply_permission(&p, granted),
            Ask::Prompt => match self.windows[w].tabs[t].ask_permission(p) {
                // No caber no es que el usuario haya bloqueado el microfono.
                Some(PermissionPrompt { capture: Some(token), .. }) => self.s.procs.capture_permission(token, None),
                Some(extra) => self.reply_permission(&extra, false),
                None => self.windows[w].redraw(),
            },
            Ask::QuietDeny => {
                let tb = &mut self.windows[w].tabs[t];
                if tb.quiet_denials.len() >= MAX_QUEUED {
                    return self.reply_permission(&p, false);
                }
                let delay = quiet_delay(rsm_sys::crypto::random_u64().unwrap_or(500));
                tb.quiet_denials.push((VisibleDelay::new(delay), p));
            }
        }
    }

    /// Manda al motor lo decidido sobre `origin`: lo ven sus documentos (`permissions.query`,
    /// `Notification.permission`, los dispositivos de captura).
    pub(crate) fn send_site_permissions(&mut self, incognito: bool, origin: &str) {
        let decided = crate::capture::decided(&self.s.profile.settings, &self.s.incog_permissions, incognito, origin);
        self.s.procs.set_site_permissions(incognito, origin, decided);
    }

    /// Lo decidido cambio: se vuelve a mandar lo de los documentos que hay.
    pub(crate) fn sync_permissions(&mut self) {
        for (incognito, origin) in self.s.procs.permission_sites() {
            self.send_site_permissions(incognito, &origin);
        }
    }

    /// «Restablecer permisos» y borrar los datos del sitio: en la ventana de incognito, solo lo
    /// decidido en ella.
    pub(super) fn forget_site_permissions(&mut self, incognito: bool, origin: &str) {
        if incognito {
            self.s.incog_permissions.permissions.retain(|(o, _)| o != origin);
        } else {
            self.s.profile.remove_permissions(origin);
        }
        self.s.procs.revoke_capture(incognito, origin);
        self.sync_permissions();
        self.s.procs.location_revoked(origin, incognito);
    }

    /// La pregunta de una pagina que no esta en ninguna pestana a la vista se deniega.
    pub(super) fn reply_unseen_permission(&mut self, page: PageId, request: u32, kind: PermissionKind) {
        if kind == PermissionKind::ClipboardRead {
            self.s.procs.clipboard_read_reply(page, request, Err(ClipboardStatus::NotAllowed));
        } else if kind == PermissionKind::Geolocation {
            self.s.procs.location_decision(request, false);
        } else {
            self.s.procs.permission_reply(page, request, false);
        }
    }

    /// La pagina de `page` esta a la vista en una ventana con el foco.
    fn page_has_focus(&self, page: PageId) -> bool {
        self.find_page(page).is_some_and(|(w, t)| self.windows[w].focused && self.windows[w].active == t)
    }

    /// Una pagina (o su script) escribe en el portapapeles. Solo la pestana activa de una ventana
    /// con el foco; un script, ademas, con el foco en el contenido.
    pub(super) fn page_copies(&mut self, w: usize, t: usize, data: Contents, reply: Option<(PageId, u64, u32)>) {
        let win = &self.windows[w];
        let status = if !win.focused || win.active != t || (reply.is_some() && win.focus != Focus::Content) {
            ClipboardStatus::NotFocused
        } else if self.s.page_clipboard.write(data) {
            ClipboardStatus::Ok
        } else {
            ClipboardStatus::Failed
        };
        if let Some(reply) = reply {
            self.s.procs.clipboard_write_reply(reply, status);
        }
    }

    /// Contesta sin que el usuario haya decidido ahora.
    fn reply_permission(&mut self, p: &PermissionPrompt, granted: bool) {
        if let Some(token) = p.capture {
            self.s.procs.capture_permission(token, Some(granted));
        } else if p.kind == PermissionKind::ClipboardRead {
            let result = if !granted {
                Err(ClipboardStatus::Blocked)
            } else if !self.page_has_focus(p.page) {
                Err(ClipboardStatus::NotFocused)
            } else {
                self.s.page_clipboard.read(true).ok_or(ClipboardStatus::Failed)
            };
            self.s.procs.clipboard_read_reply(p.page, p.request, result);
        } else if p.kind == PermissionKind::Geolocation {
            self.s.procs.location_decision(p.request, granted);
        } else if p.kind == PermissionKind::StorageAccess {
            // Una denegacion asi no se recuerda para el par de sitios.
            let _ = self.s.procs.storage_access_reply(p.page, p.request, granted.then_some(true));
        } else {
            self.s.procs.permission_reply(p.page, p.request, granted);
        }
    }

    /// El usuario contesta la pregunta a la vista de la pestana activa: vale tambien para las
    /// iguales que esperaban, y sale la siguiente.
    pub(super) fn answer_permission(&mut self, w: usize, granted: bool) {
        let incognito = self.windows[w].incognito;
        let t = self.windows[w].active;
        let tb = &mut self.windows[w].tabs[t];
        let Some(first) = tb.permission.take() else { return };
        let same = tb.take_same(&first);
        for p in std::iter::once(first).chain(same) {
            if let Some(token) = p.capture {
                // Vale para ese documento; en el sitio no se guarda nada.
                self.s.procs.capture_permission(token, Some(granted));
            } else if p.kind == PermissionKind::StorageAccess {
                if let Some((embedded, top)) = self.s.procs.storage_access_reply(p.page, p.request, Some(granted))
                    && !incognito
                {
                    crate::host::storage_access::remember_access(&mut self.s.profile.settings.permissions, &embedded, &top, Some(granted));
                    self.s.profile.dirty_settings = true;
                }
            } else {
                self.reply_permission(&p, granted);
                let (normal, private) = (&mut self.s.profile.settings, &mut self.s.incog_permissions);
                self.s.profile.dirty_settings |= remember(normal, private, incognito, &p.origin.serialize(), p.kind as u32, granted);
            }
        }
        while self.windows[w].tabs[t].permission.is_none() {
            let Some(next) = self.windows[w].tabs[t].permission_queue.pop_front() else { break };
            self.permission_request(w, t, next);
        }
        self.sync_permissions();
        self.windows[w].redraw();
    }

    /// El usuario cierra con Escape la pregunta a la vista sin contestarla: la pagina la ve sin
    /// decidir y no se recuerda nada.
    pub(super) fn dismiss_question(&mut self, w: usize) {
        let (t, incognito) = (self.windows[w].active, self.windows[w].incognito);
        let tb = &mut self.windows[w].tabs[t];
        if let Some(first) = tb.permission.take() {
            let same = tb.take_same(&first);
            // Cuenta para bloquear el origen (ver `permission_policy`).
            if first.kind != PermissionKind::StorageAccess && first.capture.is_none() {
                let (normal, private) = (&mut self.s.profile.settings, &mut self.s.incog_permissions);
                self.s.profile.dirty_settings |= dismissed(normal, private, incognito, &first.origin.serialize(), first.kind as u32, today());
            }
            for p in std::iter::once(first).chain(same) {
                if let Some(token) = p.capture {
                    self.s.procs.capture_permission(token, None);
                } else if p.kind == PermissionKind::StorageAccess {
                    let _ = self.s.procs.storage_access_reply(p.page, p.request, None);
                } else if p.kind == PermissionKind::ClipboardRead {
                    self.s.procs.clipboard_read_reply(p.page, p.request, Err(ClipboardStatus::NotAllowed));
                } else if p.kind == PermissionKind::Geolocation {
                    self.s.procs.location_decision(p.request, false);
                } else {
                    self.s.procs.permission_dismiss(p.page, p.request);
                }
            }
            while self.windows[w].tabs[t].permission.is_none() {
                let Some(next) = self.windows[w].tabs[t].permission_queue.pop_front() else { break };
                self.permission_request(w, t, next);
            }
        } else if let Some(p) = tb.download_prompt.take() {
            p.reject();
        }
        self.windows[w].redraw();
    }

    /// Las denegaciones sin preguntar de incognito que ya cumplieron su plazo. Como en Chrome,
    /// solo cuenta el tiempo con la pestana a la vista.
    pub(crate) fn tick_permissions(&mut self) {
        let now = self.s.clock.now();
        for w in 0..self.windows.len() {
            let win = &mut self.windows[w];
            let (incognito, active, shown) = (win.incognito, win.active, !win.win.is_minimized());
            let mut due = Vec::new();
            for (t, tb) in win.tabs.iter_mut().enumerate() {
                tb.quiet_denials.retain_mut(|(delay, p)| {
                    let done = delay.tick(now, shown && t == active);
                    if done {
                        due.push(p.clone());
                    }
                    !done
                });
            }
            for p in due {
                self.reply_permission(&p, false);
                let (normal, private) = (&mut self.s.profile.settings, &mut self.s.incog_permissions);
                self.s.profile.dirty_settings |= remember(normal, private, incognito, &p.origin.serialize(), p.kind as u32, false);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_url::Url;

    fn prompt(request: u32, kind: PermissionKind, url: &str) -> PermissionPrompt {
        PermissionPrompt { page: 1, request, kind, origin: Url::parse(url).unwrap().origin(), capture: None }
    }

    /// Una segunda pregunta no pisa la primera: esperan por orden, con un tope.
    #[test]
    fn prompts_queue_up_to_a_limit() {
        let mut tab = Tab::new(1);
        let first = prompt(1, PermissionKind::Notifications, "https://a.example/");
        assert!(tab.ask_permission(first.clone()).is_none());
        for i in 0..MAX_QUEUED as u32 {
            assert!(tab.ask_permission(prompt(2 + i, PermissionKind::StorageAccess, "https://b.example/")).is_none());
        }
        assert_eq!(tab.ask_permission(prompt(99, PermissionKind::StorageAccess, "https://c.example/")).map(|p| p.request), Some(99));
        assert_eq!(tab.permission.as_ref().map(|p| p.request), Some(1));
        assert_eq!(tab.permission_queue.iter().map(|p| p.request).collect::<Vec<_>>(), vec![2, 3, 4, 5]);
        assert_eq!(tab.take_same(&first).len(), 0);
        let b = tab.permission_queue[0].clone();
        assert_eq!(tab.take_same(&b).len(), MAX_QUEUED);
        assert!(tab.awaits_permission());
        tab.drop_permissions();
        assert!(!tab.awaits_permission());
    }

    /// La respuesta a una pregunta de microfono no alcanza a la de otro documento del mismo sitio.
    #[test]
    fn a_capture_answer_covers_only_its_own_document() {
        let mut tab = Tab::new(1);
        let capture = |token| PermissionPrompt { capture: Some(token), ..prompt(token as u32, PermissionKind::Microphone, "https://a.example/") };
        assert!(tab.ask_permission(capture(1)).is_none());
        assert!(tab.ask_permission(capture(2)).is_none());
        assert!(tab.take_same(&capture(1)).is_empty());
        assert_eq!(tab.permission_queue.len(), 1);
    }
}
