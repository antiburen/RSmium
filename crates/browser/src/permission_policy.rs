//! Que decision de permiso vale en cada perfil y cuando llega una denegacion sin preguntar.
//!
//! Como Chrome, una ventana de incognito no hereda lo que se concedio en el perfil normal (vuelve
//! a preguntar) pero si lo que se bloqueo, y lo que se decide en ella vive solo en memoria hasta
//! que se cierra la ultima. Las notificaciones, ademas, se deniegan alli sin preguntar.
//!
//! Como Chrome, quien cierra tres veces la pregunta de un origen sin contestarla lo deja
//! bloqueado una semana. La cuenta va en `Settings::permissions` (ver [`RECORD`]), asi que se
//! guarda con el perfil y la borran «Restablecer permisos» y el borrado de datos.

use crate::profile::Settings;
use rsm_protocol::PermissionKind;
use rsm_url::Origin;
use std::time::{Duration, Instant};

/// Decisiones que recuerda la sesion de incognito; con mas, se olvida la mas antigua.
const MAX_INCOGNITO: usize = 1024;

/// Veces que se cierra la pregunta sin contestar antes de bloquear, y dias que dura (como Chrome).
const DISMISSALS_BEFORE_BLOCK: u32 = 3;
const EMBARGO_DAYS: u32 = 7;
/// Marca las entradas que cuentan cierres: `RECORD | dia en que acaba el bloqueo << 8 | veces << 5
/// | tipo`. Ningun tipo de permiso llega a valores asi.
const RECORD: u32 = 1 << 31;
const COUNT_MAX: u32 = 7;

/// Dias desde 1970.
pub(crate) fn today() -> u32 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| (d.as_secs() / 86_400) as u32)
}

/// El tipo de permiso de una entrada de `Settings::permissions`.
fn kind_of(k: u32) -> u32 {
    if k & RECORD != 0 { k & 31 } else { k >> 1 }
}

/// (cierres, dia en que acaba el bloqueo) de `origin` para `kind`.
fn record(s: &Settings, origin: &str, kind: u32) -> (u32, u32) {
    let found = s.permissions.iter().find(|(o, k)| k & RECORD != 0 && kind_of(*k) == kind && o == origin);
    found.map_or((0, 0), |(_, k)| ((k >> 5) & COUNT_MAX, (k >> 8) & 0xffff))
}

fn embargoed(s: &Settings, origin: &str, kind: u32, day: u32) -> bool {
    day < record(s, origin, kind).1
}

fn forget_dismissals(s: &mut Settings, origin: &str, kind: u32) {
    s.permissions.retain(|(o, k)| !(k & RECORD != 0 && kind_of(*k) == kind && o == origin));
}

/// El usuario cerro sin contestar la pregunta de `origin` el dia `day`. `true` si cambio el
/// perfil (hay que guardarlo).
pub(crate) fn dismissed(normal: &mut Settings, private: &mut Settings, incognito: bool, origin: &str, kind: u32, day: u32) -> bool {
    let s = if incognito { private } else { normal };
    let count = (record(s, origin, kind).0 + 1).min(COUNT_MAX);
    let until = if count >= DISMISSALS_BEFORE_BLOCK { (day + EMBARGO_DAYS).min(0xffff) } else { 0 };
    forget_dismissals(s, origin, kind);
    s.permissions.push((origin.to_string(), RECORD | until << 8 | count << 5 | (kind & 31)));
    if incognito && s.permissions.len() > MAX_INCOGNITO {
        s.permissions.remove(0);
    }
    !incognito
}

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
    saved_on(normal, private, incognito, origin, kind, today())
}

fn saved_on(normal: &Settings, private: &Settings, incognito: bool, origin: &str, kind: u32, day: u32) -> Option<bool> {
    let chosen = if incognito {
        private.permission(origin, kind).or_else(|| normal.permission(origin, kind).filter(|granted| !granted))
    } else {
        normal.permission(origin, kind)
    };
    // Sin decision, lo bloqueado por cerrar la pregunta (en incognito tambien lo del perfil).
    let blocked = embargoed(normal, origin, kind, day) || (incognito && embargoed(private, origin, kind, day));
    chosen.or(blocked.then_some(false))
}

/// Recuerda una decision del usuario donde toca. `true` si cambio el perfil (hay que guardarlo).
pub(crate) fn remember(normal: &mut Settings, private: &mut Settings, incognito: bool, origin: &str, kind: u32, granted: bool) -> bool {
    forget_dismissals(if incognito { &mut *private } else { &mut *normal }, origin, kind);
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
        if o == origin && !kinds.contains(&kind_of(*k)) {
            kinds.push(kind_of(*k));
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

    /// Tres cierres sin contestar bloquean el origen una semana; contestar o restablecer borra la
    /// cuenta. Lo de incognito no toca el perfil, y lo del perfil vale en incognito.
    #[test]
    fn dismissing_three_times_blocks_for_a_week() {
        let (mut normal, mut private) = (Settings::default(), Settings::default());
        let site = "https://a.example";
        let day = today();
        for n in 1..=3 {
            assert_eq!(saved_on(&normal, &private, false, site, NOTIF, day), None, "tras {}", n - 1);
            assert!(dismissed(&mut normal, &mut private, false, site, NOTIF, day));
        }
        assert_eq!(saved_on(&normal, &private, false, site, NOTIF, day + 6), Some(false));
        assert_eq!(saved_on(&normal, &private, true, site, NOTIF, day), Some(false));
        assert_eq!(saved_on(&normal, &private, false, site, 0, day), None, "solo ese permiso");
        assert_eq!(normal.permissions.len(), 1);
        assert_eq!(listed(&normal, &private, false, site), vec![(NOTIF, false)]);
        assert_eq!(saved_on(&normal, &private, false, site, NOTIF, day + 7), None);
        // Pasado el bloqueo, un cierre mas vuelve a bloquear.
        dismissed(&mut normal, &mut private, false, site, NOTIF, day + 7);
        assert_eq!(saved_on(&normal, &private, false, site, NOTIF, day + 7), Some(false));
        remember(&mut normal, &mut private, false, site, NOTIF, true);
        assert_eq!(saved_on(&normal, &private, false, site, NOTIF, day + 7), Some(true));
        assert_eq!(normal.permissions.len(), 1);
        let before = normal.permissions.clone();
        for _ in 0..3 {
            assert!(!dismissed(&mut normal, &mut private, true, "https://b.example", NOTIF, day));
        }
        assert_eq!(normal.permissions, before);
        assert_eq!(saved_on(&normal, &private, true, "https://b.example", NOTIF, day), Some(false));
        assert_eq!(saved_on(&normal, &private, false, "https://b.example", NOTIF, day), None);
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
