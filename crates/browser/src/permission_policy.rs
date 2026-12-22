//! Que decision de permiso vale en cada perfil y cuando llega una denegacion sin preguntar.
//!
//! Como Chrome, una ventana de incognito no hereda lo que se concedio en el perfil normal (vuelve
//! a preguntar) pero si lo que se bloqueo, y lo que se decide en ella vive solo en memoria hasta
//! que se cierra la ultima. Las notificaciones, ademas, se deniegan alli sin preguntar.

use crate::profile::Settings;
use rsm_protocol::PermissionKind;
use rsm_url::Origin;
use std::time::{Duration, Instant};

/// Decisiones que recuerda la sesion de incognito; con mas, se olvida la mas antigua.
const MAX_INCOGNITO: usize = 1024;

/// Que se hace con lo que pide una pagina.
#[derive(Debug, PartialEq, Eq)]
pub(crate) enum Ask {
    Reply(bool),
    Prompt,
    /// Denegar pasado un rato y sin preguntar (ver [`quiet_delay`]).
    QuietDeny,
}

/// La decision que vale para `origin` en una ventana normal o de incognito. `private`: lo decidido
/// en incognito.
pub(crate) fn saved(normal: &Settings, private: &Settings, incognito: bool, origin: &str, kind: u32) -> Option<bool> {
    if !incognito {
        return normal.permission(origin, kind);
    }
    private.permission(origin, kind).or_else(|| normal.permission(origin, kind).filter(|granted| !granted))
}

/// Recuerda una decision del usuario donde toca. `true` si cambio el perfil (hay que guardarlo).
pub(crate) fn remember(normal: &mut Settings, private: &mut Settings, incognito: bool, origin: &str, kind: u32, granted: bool) -> bool {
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
pub(crate) fn listed(normal: &Settings, private: &Settings, incognito: bool, origin: &str) -> Vec<(u32, bool)> {
    let own = incognito.then_some(&private.permissions);
    let mut kinds: Vec<u32> = Vec::new();
    for (o, k) in normal.permissions.iter().chain(own.into_iter().flatten()) {
        if o == origin && !kinds.contains(&(k >> 1)) {
            kinds.push(k >> 1);
        }
    }
    kinds.into_iter().filter_map(|k| saved(normal, private, incognito, origin, k).map(|g| (k, g))).collect()
}

pub(crate) fn decide(normal: &Settings, private: &Settings, incognito: bool, origin: &Origin, kind: PermissionKind) -> Ask {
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
pub(crate) fn quiet_delay(random: u64) -> Duration {
    Duration::from_millis(1000 + random % 1000)
}

/// Un plazo que solo corre con la pestana a la vista, como los de Chrome.
pub(crate) struct VisibleDelay {
    left: Duration,
    /// La ultima vez que se miro, si estaba a la vista.
    seen: Option<Instant>,
}

impl VisibleDelay {
    pub(crate) fn new(left: Duration) -> VisibleDelay {
        VisibleDelay { left, seen: None }
    }

    /// Se llama cada poco con lo que hay. `true`: ya paso el plazo entero a la vista.
    pub(crate) fn tick(&mut self, now: Instant, visible: bool) -> bool {
        // Solo cuenta el tramo entre dos miradas seguidas con la pestana a la vista.
        if let Some(seen) = self.seen.filter(|_| visible) {
            self.left = self.left.saturating_sub(now.saturating_duration_since(seen));
        }
        self.seen = visible.then_some(now);
        visible && self.left.is_zero()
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

    #[test]
    fn a_quiet_denial_counts_only_visible_time() {
        let t0 = Instant::now();
        let at = |ms| t0 + Duration::from_millis(ms);
        let mut d = VisibleDelay::new(Duration::from_millis(1000));
        assert!(!d.tick(at(0), true));
        assert!(!d.tick(at(250), true));
        // Oculta: ni una hora cuenta, ni el tramo hasta la primera mirada al volver.
        assert!(!d.tick(at(500), false));
        assert!(!d.tick(at(3_600_000), false));
        assert!(!d.tick(at(3_600_250), true));
        assert!(!d.tick(at(3_600_999), true));
        assert!(d.tick(at(3_601_000), true));
        // Con el plazo cumplido y oculta, espera a que se vea.
        assert!(!d.tick(at(3_601_250), false));
        assert!(d.tick(at(3_601_500), true));
    }
}
