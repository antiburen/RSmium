//! Permisos de sitio: que decision vale en cada perfil y las preguntas de cada pestana.
//!
//! Como Chrome, una ventana de incognito no hereda lo que se concedio en el perfil normal (vuelve
//! a preguntar) pero si lo que se bloqueo, y lo que se decide en ella vive solo en memoria hasta
//! que se cierra la ultima. Las notificaciones, ademas, se deniegan alli sin preguntar.

use super::App;
use super::tab::{PermissionPrompt, Tab};
use crate::profile::Settings;
use rsm_protocol::PermissionKind;
use rsm_url::Origin;
use std::time::{Duration, Instant};

/// Preguntas de una pestana que esperan detras de la que se ve; las demas se deniegan.
pub const MAX_QUEUED: usize = 4;
/// Decisiones que recuerda la sesion de incognito; con mas, se olvida la mas antigua.
const MAX_INCOGNITO: usize = 1024;

/// Que se hace con lo que pide una pagina.
#[derive(Debug, PartialEq, Eq)]
enum Ask {
    Reply(bool),
    Prompt,
    /// Denegar pasado un rato y sin preguntar (ver [`quiet_delay`]).
    QuietDeny,
}

/// La decision que vale para `origin` en una ventana normal o de incognito. `private`: lo decidido
/// en incognito.
pub fn saved(normal: &Settings, private: &Settings, incognito: bool, origin: &str, kind: u32) -> Option<bool> {
    if !incognito {
        return normal.permission(origin, kind);
    }
    private.permission(origin, kind).or_else(|| normal.permission(origin, kind).filter(|granted| !granted))
}

/// Recuerda una decision del usuario donde toca. `true` si cambio el perfil (hay que guardarlo).
pub fn remember(normal: &mut Settings, private: &mut Settings, incognito: bool, origin: &str, kind: u32, granted: bool) -> bool {
    if !incognito {
        normal.set_permission(origin, kind, Some(granted));
        return true;
    }
    private.set_permission(origin, kind, Some(granted));
    if private.permissions.len() > MAX_INCOGNITO {
        private.permissions.remove(0);
    }
    false
}

/// Las decisiones que valen para `origin` en la ventana: (tipo, concedido).
pub fn listed(normal: &Settings, private: &Settings, incognito: bool, origin: &str) -> Vec<(u32, bool)> {
    let own = incognito.then_some(&private.permissions);
    let mut kinds: Vec<u32> = Vec::new();
    for (o, k) in normal.permissions.iter().chain(own.into_iter().flatten()) {
        if o == origin && !kinds.contains(&(k >> 1)) {
            kinds.push(k >> 1);
        }
    }
    kinds.into_iter().filter_map(|k| saved(normal, private, incognito, origin, k).map(|g| (k, g))).collect()
}

fn decide(normal: &Settings, private: &Settings, incognito: bool, origin: &Origin, kind: PermissionKind) -> Ask {
    // Todos los origenes opacos se escriben igual (`null`): ni se pregunta ni se recuerda.
    if origin.is_opaque() {
        return Ask::Reply(false);
    }
    match saved(normal, private, incognito, &origin.serialize(), kind as u32) {
        Some(granted) => Ask::Reply(granted),
        None if incognito && kind == PermissionKind::Notifications => Ask::QuietDeny,
        None => Ask::Prompt,
    }
}

/// Lo que tarda en llegar la denegacion sin preguntar de incognito: como Chrome, entre uno y dos
/// segundos al azar, como si el usuario hubiera contestado; una respuesta inmediata delataria el
/// modo incognito a la pagina.
fn quiet_delay(random: u64) -> Duration {
    Duration::from_millis(1000 + random % 1000)
}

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

    /// Saca de la cola las que piden lo mismo que `p`: se contestan a la vez.
    fn take_same(&mut self, p: &PermissionPrompt) -> Vec<PermissionPrompt> {
        let (same, rest) = self.permission_queue.drain(..).partition(|q| q.kind == p.kind && q.origin == p.origin);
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
                Some(extra) => self.reply_permission(&extra, false),
                None => self.windows[w].redraw(),
            },
            Ask::QuietDeny => {
                let tb = &mut self.windows[w].tabs[t];
                if tb.quiet_denials.len() >= MAX_QUEUED {
                    return self.reply_permission(&p, false);
                }
                let delay = quiet_delay(rsm_sys::crypto::random_u64().unwrap_or(500));
                tb.quiet_denials.push((Instant::now() + delay, p));
            }
        }
    }

    /// «Restablecer permisos» y borrar los datos del sitio: en la ventana de incognito, solo lo
    /// decidido en ella.
    pub(super) fn forget_site_permissions(&mut self, incognito: bool, origin: &str) {
        let settings = if incognito { &mut self.s.incog_permissions } else { &mut self.s.profile.settings };
        settings.permissions.retain(|(o, _)| o != origin);
        self.s.profile.dirty_settings |= !incognito;
    }

    /// Contesta sin que el usuario haya decidido ahora.
    fn reply_permission(&mut self, p: &PermissionPrompt, granted: bool) {
        if p.kind == PermissionKind::StorageAccess {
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
            if p.kind == PermissionKind::StorageAccess {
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
        self.windows[w].redraw();
    }

    /// Las denegaciones sin preguntar de incognito a las que les llego la hora. Como en Chrome,
    /// solo con la pestana a la vista.
    pub(super) fn tick_permissions(&mut self) {
        let now = Instant::now();
        for w in 0..self.windows.len() {
            let incognito = self.windows[w].incognito;
            let t = self.windows[w].active;
            let Some(tb) = self.windows[w].tabs.get_mut(t) else { continue };
            let (due, rest): (Vec<_>, Vec<_>) = std::mem::take(&mut tb.quiet_denials).into_iter().partition(|d| d.0 <= now);
            tb.quiet_denials = rest;
            for (_, p) in due {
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

    const NOTIF: u32 = PermissionKind::Notifications as u32;

    fn origin(s: &str) -> Origin {
        Url::parse(s).unwrap().origin()
    }

    fn prompt(request: u32, kind: PermissionKind, url: &str) -> PermissionPrompt {
        PermissionPrompt { page: 1, request, kind, origin: origin(url) }
    }

    /// Como Chrome: en incognito lo concedido en el perfil normal no vale, lo bloqueado si, y lo
    /// decidido alli no toca el perfil.
    #[test]
    fn incognito_inherits_blocks_but_not_grants() {
        let (mut normal, mut private) = (Settings::default(), Settings::default());
        let (yes, no) = ("https://si.example", "https://no.example");
        assert!(remember(&mut normal, &mut private, false, yes, NOTIF, true));
        assert!(remember(&mut normal, &mut private, false, no, NOTIF, false));
        assert_eq!(saved(&normal, &private, false, yes, NOTIF), Some(true));
        assert_eq!(saved(&normal, &private, true, yes, NOTIF), None);
        assert_eq!(saved(&normal, &private, true, no, NOTIF), Some(false));
        assert_eq!(listed(&normal, &private, true, yes), vec![]);
        assert_eq!(listed(&normal, &private, true, no), vec![(NOTIF, false)]);
        let before = normal.permissions.clone();
        assert!(!remember(&mut normal, &mut private, true, yes, 0, true));
        assert_eq!(normal.permissions, before);
        assert_eq!(saved(&normal, &private, true, yes, 0), Some(true));
        assert_eq!(saved(&normal, &private, false, yes, 0), None);
        assert_eq!(listed(&normal, &private, true, yes), vec![(0, true)]);
        assert_eq!(listed(&normal, &private, false, yes), vec![(NOTIF, true)]);
        for i in 0..MAX_INCOGNITO + 10 {
            remember(&mut normal, &mut private, true, &format!("https://{i}.example"), NOTIF, false);
        }
        assert_eq!(private.permissions.len(), MAX_INCOGNITO);
    }

    #[test]
    fn what_is_asked_in_each_profile() {
        let (mut normal, private) = (Settings::default(), Settings::default());
        let site = origin("https://a.example/");
        let notif = PermissionKind::Notifications;
        assert_eq!(decide(&normal, &private, false, &site, notif), Ask::Prompt);
        assert_eq!(decide(&normal, &private, true, &site, notif), Ask::QuietDeny);
        assert_eq!(decide(&normal, &private, true, &site, PermissionKind::Geolocation), Ask::Prompt);
        normal.set_permission(&site.serialize(), NOTIF, Some(true));
        assert_eq!(decide(&normal, &private, false, &site, notif), Ask::Reply(true));
        assert_eq!(decide(&normal, &private, true, &site, notif), Ask::QuietDeny);
        // Un `null` guardado no vale para ningun origen opaco.
        normal.set_permission("null", NOTIF, Some(true));
        assert_eq!(decide(&normal, &private, false, &Origin::new_opaque(), notif), Ask::Reply(false));
        for r in [0, 999, 1000, u64::MAX] {
            assert!((Duration::from_secs(1)..Duration::from_secs(2)).contains(&quiet_delay(r)));
        }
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
}
