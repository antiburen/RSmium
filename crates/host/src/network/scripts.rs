//! Lo que el navegador decide y prepara para los scripts de las paginas: si un sitio puede
//! ejecutarlos, la copia de cookies y de `localStorage` con la que empieza cada documento,
//! la zona horaria del usuario y los enlaces que cada sitio puede ver como visitados.
//!
//! - **Zona horaria**: el renderer no puede preguntar a Windows, asi que recibe la tabla de
//!   cambios de hora de [`ZONE_YEARS`] alrededor del ano en curso, calculada aqui con
//!   `rsm_sys::time::offsets_at`. Las fechas fuera de ese rango usan el desplazamiento del
//!   extremo mas cercano.
//! - **Enlaces visitados**: el renderer nunca ve el historial. Cada sitio solo recibe los
//!   enlaces que el mismo llevo al usuario a seguir desde sus paginas (particion por sitio de
//!   nivel superior y origen), algo que ya sabe porque vio el clic. No hay nada que medir por
//!   tiempos: un enlace a una pagina que el usuario visito por otro camino no se marca. Vive
//!   en memoria durante la sesion y no se guarda en incognito.

use super::broker::DocContext;
use crate::host::NetContext;
use rsm_net::cookies::{CookieContext, SameSiteContext};
use rsm_protocol::{DocumentId, PageId, StorageOp, StorageResult, ToRenderer, limits};
use rsm_url::Url;
use std::collections::{HashMap, VecDeque};

/// Anos antes y despues del actual que cubre la tabla de la zona horaria.
pub const ZONE_YEARS: i64 = 40;
/// Enlaces visitados que se recuerdan por particion, y particiones.
const MAX_VISITED: usize = 2000;
const MAX_PARTITIONS: usize = 2000;
const DAY_MS: i64 = 86_400_000;

pub struct ScriptPolicy {
    /// JavaScript activado por defecto.
    pub enabled: bool,
    /// Excepciones por servidor: `true` permite, `false` bloquea.
    pub sites: HashMap<String, bool>,
    pub languages: Vec<String>,
    /// Hay proveedor de claves de acceso: los documentos ven `navigator.credentials`.
    pub passkeys: bool,
    /// El integrador captura: los documentos ven `navigator.mediaDevices`.
    pub(crate) capture: bool,
    /// El navegador da acceso a los dispositivos del equipo: los documentos ven
    /// `navigator.geolocation`.
    pub(crate) devices: bool,
    /// Y ademas puede abrirlos: ven `getUserMedia`.
    pub(crate) capture_streams: bool,
    /// El navegador ofrece service workers: los documentos ven `navigator.serviceWorker`.
    pub(crate) service_workers: bool,
    /// Preferencia del sistema; las paginas la ven y el desplazamiento la respeta.
    pub reduced_motion: bool,
    /// «Abrir los PDF en RSmium»: si no, se descargan y las paginas no ven el visor.
    pub pdf_viewer: bool,
    time_zone: Vec<(i64, i32)>,
    /// Lo que el usuario cambio en incognito, encima de `sites`. Solo en memoria.
    incognito_sites: HashMap<String, bool>,
    visited: HashMap<(String, String), VecDeque<String>>,
}

impl Default for ScriptPolicy {
    fn default() -> Self {
        let now = unix_ms();
        let span = ZONE_YEARS * 366 * DAY_MS;
        ScriptPolicy {
            enabled: true,
            sites: HashMap::new(),
            languages: Vec::new(),
            reduced_motion: rsm_sys::window::prefers_reduced_motion(),
            pdf_viewer: true,
            passkeys: false,
            capture: false,
            devices: false,
            capture_streams: false,
            service_workers: false,
            time_zone: zone_table(now - span, now + span, &|t| rsm_sys::time::offsets_at(t).map(|o| o.total_minutes).unwrap_or(0)),
            incognito_sites: HashMap::new(),
            visited: HashMap::new(),
        }
    }
}

fn unix_ms() -> i64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_millis() as i64)
}

/// Cambios de desplazamiento entre `from` y `to` (ms UTC), con precision de un minuto.
/// Muestrea cada dia y afina cada cambio por biseccion.
pub fn zone_table(from: i64, to: i64, offset: &dyn Fn(i64) -> i32) -> Vec<(i64, i32)> {
    let mut out = vec![(from, offset(from))];
    let mut t = from;
    while t < to && out.len() < limits::MAX_TIME_CHANGES {
        let next = (t + DAY_MS).min(to);
        let (a, b) = (offset(t), offset(next));
        if a != b {
            let (mut lo, mut hi) = (t, next);
            while hi - lo > 60_000 {
                let mid = lo + (hi - lo) / 2;
                if offset(mid) == a { lo = mid } else { hi = mid }
            }
            // El cambio cae en un minuto exacto.
            out.push((hi - hi.rem_euclid(60_000), b));
        }
        t = next;
    }
    out
}

/// Como se guarda la preferencia de JavaScript entre los permisos del perfil: tipo propio y
/// una clave que no es un origen (`js:*` para el ajuste general, `js:servidor` por sitio).
pub const KIND: u32 = 30;
const PREFIX: &str = "js:";

impl ScriptPolicy {
    /// La de un navegador que ofrece (o no) claves de acceso.
    pub(crate) fn offering_passkeys(passkeys: bool) -> ScriptPolicy {
        ScriptPolicy { passkeys, ..ScriptPolicy::default() }
    }

    /// Lee la preferencia del usuario de los permisos guardados y sus idiomas.
    pub fn load(&mut self, permissions: &[(String, u32)], languages: &[String]) {
        self.enabled = true;
        self.sites.clear();
        self.languages = languages.to_vec();
        self.pdf_viewer = pdf_viewer_enabled(permissions);
        for (key, v) in permissions {
            let Some(host) = key.strip_prefix(PREFIX).filter(|_| v >> 1 == KIND) else { continue };
            if host == "*" {
                self.enabled = v & 1 == 1;
            } else {
                self.sites.insert(host.to_string(), v & 1 == 1);
            }
        }
    }

    /// Cambia el ajuste general y lo anota en los permisos del perfil.
    pub fn set_enabled(&mut self, permissions: &mut Vec<(String, u32)>, enabled: bool) {
        self.enabled = enabled;
        permissions.retain(|(k, _)| k != "js:*");
        if !enabled {
            permissions.push(("js:*".into(), KIND << 1));
        }
    }

    /// Cambia la excepcion de un servidor: si coincide con el ajuste general, se quita.
    pub fn set_site(&mut self, permissions: &mut Vec<(String, u32)>, host: &str, allow: bool) {
        let key = format!("{PREFIX}{host}");
        permissions.retain(|(k, _)| *k != key);
        self.sites.remove(host);
        if allow != self.enabled && !host.is_empty() && host != "*" {
            self.sites.insert(host.to_string(), allow);
            permissions.push((key, (KIND << 1) | u32::from(allow)));
        }
    }

    /// El usuario cambia si el sitio de `url` puede ejecutar scripts. En incognito se recuerda
    /// solo en memoria; si no, en `permissions`, y devuelve `true` (hay que guardar el perfil).
    pub fn toggle_site(&mut self, permissions: &mut Vec<(String, u32)>, url: &Url, incognito: bool) -> bool {
        let allow = !self.allows_in(url, incognito);
        let host = url.host_str().unwrap_or("");
        if !incognito {
            self.set_site(permissions, host, allow);
            return true;
        }
        if !host.is_empty() {
            self.incognito_sites.insert(host.to_string(), allow);
        }
        false
    }

    /// Se cerro la ultima ventana de incognito.
    pub fn forget_incognito(&mut self) {
        self.incognito_sites.clear();
    }

    /// Es una preferencia de JavaScript: sobrevive a "restablecer permisos".
    pub fn is_preference(key: &str) -> bool {
        key.starts_with(PREFIX)
            || key == WEBM_KEY
            || key == GPU_OFF_KEY
            || key == rsm_profile::locale::UI_LANGUAGE_KEY
            || key == PDF_DOWNLOAD_KEY
            || key == crate::frames::storage_access::THIRD_PARTY_KEY
            || key == crate::frames::storage_access::CLEAR_ON_EXIT_KEY
    }

    /// "Restablecer permisos": quita los de los sitios y se queda con las preferencias.
    pub fn reset_site_settings(permissions: &mut Vec<(String, u32)>) {
        permissions.retain(|(k, _)| Self::is_preference(k));
    }

    /// Si los documentos de `url` pueden ejecutar scripts en el perfil normal.
    pub fn allows(&self, url: &Url) -> bool {
        self.allows_in(url, false)
    }

    /// Como [`Self::allows`] en el perfil que sea: incognito hereda lo del normal (como Chrome
    /// con JavaScript) y pone encima lo elegido en el.
    pub fn allows_in(&self, url: &Url, incognito: bool) -> bool {
        if !matches!(url.scheme(), "http" | "https") {
            return false;
        }
        let own = |h: &str| self.incognito_sites.get(h).filter(|_| incognito);
        url.host_str().and_then(|h| own(h).or_else(|| self.sites.get(h)).copied()).unwrap_or(self.enabled)
    }

    pub fn environment(&self) -> ToRenderer {
        ToRenderer::Environment {
            reduced_motion: self.reduced_motion,
            time_zone: self.time_zone.clone(),
            languages: self.languages.iter().take(32).cloned().collect(),
            pdf_viewer: self.pdf_viewer,
        }
    }

    /// Anota que un documento llevo al usuario a `url`.
    pub fn visited(&mut self, from: &DocContext, url: &Url) {
        if url.as_str().len() > limits::MAX_VISITED_URL {
            return;
        }
        let key = (from.top_site.serialize(), from.origin.serialize());
        if self.visited.len() >= MAX_PARTITIONS && !self.visited.contains_key(&key) {
            return;
        }
        let list = self.visited.entry(key).or_default();
        if !list.iter().any(|u| u == url.as_str()) {
            if list.len() >= MAX_VISITED {
                list.pop_front();
            }
            list.push_back(url.as_str().to_string());
        }
    }

    /// Olvida los enlaces visitados (al borrar datos de navegacion).
    pub fn clear_visited(&mut self) {
        self.visited.clear();
    }

    /// Mensaje que precede al documento `doc` de `page`.
    pub fn context(&self, page: PageId, doc: DocumentId, ctx: &DocContext, net: &NetContext, referrer: String, history_length: u32) -> ToRenderer {
        let allows = |u: &Url| self.allows_in(u, net.incognito);
        let enabled = allows(&ctx.url) || ctx.url.scheme() == "about" && ctx.network_url().is_some_and(|u| allows(&u));
        // Aislado sin `allow-scripts`: el documento no ejecuta ninguno.
        let enabled = enabled && rsm_protocol::sandbox::allows(ctx.sandbox, rsm_protocol::sandbox::SCRIPTS);
        let opaque = ctx.origin.is_opaque();
        let (mut cookies, mut local, mut visited) = (String::new(), Vec::new(), Vec::new());
        // El usuario bloqueo las cookies y datos de este origen: el documento no ve ninguno.
        let data_blocked =
            ctx.network_url().and_then(|u| u.host_str().and_then(|h| net.client.cookies().site_rule(h))) == Some(rsm_net::cookies::SiteRule::Block);
        if let Some(url) = ctx.network_url().filter(|_| enabled && !data_blocked) {
            let c = CookieContext { url: &url, top_level_site: &ctx.top_site, same_site: SameSiteContext::SameSite, http_api: false, storage_access: false };
            cookies = net.client.cookies().cookie_header(&c).unwrap_or_default();
            if cookies.len() > limits::MAX_COOKIE_STRING {
                cookies.clear();
            }
            let (partition, origin) = (crate::frames::storage_access::storage_partition(ctx, net), ctx.origin.serialize());
            if let StorageResult::Keys { keys } = net.storage.apply(&partition, &origin, &StorageOp::Keys {}) {
                let mut bytes = 0;
                for key in keys {
                    let StorageResult::Value { value: Some(value) } = net.storage.apply(&partition, &origin, &StorageOp::Get { key: key.clone() }) else {
                        continue;
                    };
                    bytes += key.len() + value.len();
                    if bytes > limits::MAX_STORAGE_ITEM {
                        break;
                    }
                    local.push((key, value));
                }
            }
        }
        if !net.incognito
            && let Some(list) = self.visited.get(&(ctx.top_site.serialize(), ctx.origin.serialize()))
        {
            visited = list.iter().cloned().collect();
        }
        ToRenderer::ScriptContext {
            page,
            doc,
            history: Default::default(),
            enabled,
            cookies_allowed: enabled && !opaque && !data_blocked,
            data_blocked,
            cookies,
            local,
            session: Default::default(),
            visited,
            referrer,
            history_length: history_length.max(1),
            time_origin_ms: unix_ms(),
            navigation: Box::new(crate::timing::no_timing()),
            navigation_kind: 0,
            redirects: 0,
            // Lo pone quien carga el documento (ver `Processes::page_permissions`).
            permissions: 0,
            cross_origin_isolated: ctx.isolation.capability(&ctx.policy),
            features: ctx.features()
                | if self.passkeys { rsm_protocol::frame_features::CREDENTIALS } else { 0 }
                | if self.capture { rsm_protocol::frame_features::CAPTURE } else { 0 }
                | if self.devices { rsm_protocol::frame_features::DEVICES } else { 0 }
                | if self.capture_streams { rsm_protocol::frame_features::CAPTURE_STREAMS } else { 0 }
                | if self.service_workers { rsm_protocol::frame_features::SERVICE_WORKERS } else { 0 },
            // Lo pone quien conoce el arbol de la pestana (`Processes::set_agent`).
            agent: 0,
            sandbox: ctx.sandbox,
        }
    }
}

/// Clave, entre los permisos del perfil, del ajuste que permite el video WebM con un
/// aislamiento menor. Solo cuenta si esta y vale 1.
pub const WEBM_KEY: &str = "medios:webm";

pub fn webm_allowed(permissions: &[(String, u32)]) -> bool {
    permissions.iter().any(|(k, v)| k == WEBM_KEY && *v == 1)
}

/// Clave del ajuste de aceleracion por hardware. Activado por defecto: la clave solo aparece
/// (con valor 1) cuando el usuario lo apaga.
pub const GPU_OFF_KEY: &str = "sistema:sin-gpu";

pub fn gpu_enabled(permissions: &[(String, u32)]) -> bool {
    !permissions.iter().any(|(k, v)| k == GPU_OFF_KEY && *v == 1)
}

pub fn set_gpu_enabled(permissions: &mut Vec<(String, u32)>, on: bool) {
    permissions.retain(|(k, _)| k != GPU_OFF_KEY);
    if !on {
        permissions.push((GPU_OFF_KEY.into(), 1));
    }
}

/// Clave del ajuste «Abrir los PDF en RSmium». Activado por defecto: la clave solo aparece (con
/// valor 1) cuando el usuario prefiere descargarlos.
pub const PDF_DOWNLOAD_KEY: &str = "pdf:descargar";

pub fn pdf_viewer_enabled(permissions: &[(String, u32)]) -> bool {
    !permissions.iter().any(|(k, v)| k == PDF_DOWNLOAD_KEY && *v == 1)
}

pub fn set_pdf_viewer(permissions: &mut Vec<(String, u32)>, on: bool) {
    permissions.retain(|(k, _)| k != PDF_DOWNLOAD_KEY);
    if !on {
        permissions.push((PDF_DOWNLOAD_KEY.into(), 1));
    }
}

pub fn set_webm_allowed(permissions: &mut Vec<(String, u32)>, on: bool) {
    permissions.retain(|(k, _)| k != WEBM_KEY);
    if on {
        permissions.push((WEBM_KEY.into(), 1));
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    /// Europa central: +60, y +120 entre el ultimo domingo de marzo y el de octubre de 2024.
    fn cet(t: i64) -> i32 {
        if (1_711_846_800_000..1_729_990_800_000).contains(&t) { 120 } else { 60 }
    }

    #[test]
    fn zone_table_finds_changes_to_the_minute() {
        let t = zone_table(1_704_067_200_000, 1_735_689_600_000, &cet);
        assert_eq!(t, [(1_704_067_200_000, 60), (1_711_846_800_000, 120), (1_729_990_800_000, 60)]);
        assert_eq!(zone_table(0, 10 * DAY_MS, &|_| -300), [(0, -300)]);
        // Una zona que cambia sin parar no desborda la tabla.
        assert!(zone_table(0, 4000 * DAY_MS, &|t| ((t / DAY_MS) % 2) as i32).len() <= limits::MAX_TIME_CHANGES);
    }

    #[test]
    fn the_real_zone_table_is_small_and_valid() {
        let p = ScriptPolicy::default();
        assert!(!p.time_zone.is_empty() && p.time_zone.len() <= 4 * ZONE_YEARS as usize + 2);
        assert!(p.environment().validate().is_ok());
    }

    #[test]
    fn pdf_viewer_setting_is_on_by_default_and_saved() {
        let mut p = ScriptPolicy::default();
        let mut saved = Vec::new();
        p.load(&saved, &[]);
        assert!(p.pdf_viewer && pdf_viewer_enabled(&saved));
        set_pdf_viewer(&mut saved, false);
        p.load(&saved, &[]);
        assert!(!p.pdf_viewer);
        assert!(matches!(p.environment(), ToRenderer::Environment { pdf_viewer: false, .. }));
        // Es una preferencia: sobrevive a «restablecer permisos».
        assert!(ScriptPolicy::is_preference(PDF_DOWNLOAD_KEY));
        set_pdf_viewer(&mut saved, true);
        assert!(saved.is_empty());
    }

    #[test]
    fn script_policy_by_site() {
        let mut p = ScriptPolicy::default();
        let mut saved = Vec::new();
        let u = |s: &str| Url::parse(s).unwrap();
        assert!(p.allows(&u("https://a.example/")));
        assert!(!p.allows(&u("file:///c:/x.html")));
        p.set_site(&mut saved, "a.example", false);
        assert!(!p.allows(&u("https://a.example/x")) && p.allows(&u("https://b.example/")));
        p.set_enabled(&mut saved, false);
        p.set_site(&mut saved, "b.example", true);
        assert!(p.allows(&u("https://b.example/")) && !p.allows(&u("https://c.example/")));
        // Lo guardado reproduce la politica al arrancar.
        let mut q = ScriptPolicy::default();
        q.load(&saved, &["es".into()]);
        assert!(!q.enabled && q.sites.get("b.example") == Some(&true) && q.sites.get("a.example") == Some(&false));
        // Una excepcion igual al ajuste general sobra.
        q.set_site(&mut saved, "a.example", false);
        assert!(!q.sites.contains_key("a.example") && saved.iter().all(|(k, _)| k != "js:a.example"));
        assert!(saved.iter().all(|(k, _)| ScriptPolicy::is_preference(k)));
    }

    /// Restablecer los permisos de los sitios no cambia el idioma de la interfaz.
    #[test]
    fn reset_keeps_the_interface_language() {
        use rsm_profile::locale::{UI_LANGUAGE_EN, set_ui_language, ui_language};
        let mut saved = vec![("camara:https://a.example".to_string(), 1)];
        set_ui_language(&mut saved, UI_LANGUAGE_EN);
        ScriptPolicy::default().set_site(&mut saved, "b.example", false);
        ScriptPolicy::reset_site_settings(&mut saved);
        assert_eq!(ui_language(&saved), UI_LANGUAGE_EN);
        assert!(saved.iter().all(|(k, _)| k != "camara:https://a.example"), "{saved:?}");
        assert!(saved.iter().any(|(k, _)| k == "js:b.example"), "la preferencia de JavaScript se queda");
    }

    #[test]
    fn visited_links_are_partitioned() {
        let mut p = ScriptPolicy::default();
        let ctx = |s: &str| {
            let url = Url::parse(s).unwrap();
            DocContext {
                top_site: rsm_url::Site::from_url(&url),
                top_origin: url.origin(),
                origin: url.origin(),
                address_space: rsm_net::AddressSpace::Public,
                url,
                isolation: Default::default(),
                policy: Default::default(),
                sandbox: 0,
            }
        };
        let (a, b) = (ctx("https://a.example/"), ctx("https://b.example/"));
        p.visited(&a, &Url::parse("https://destino.example/x").unwrap());
        let key = |c: &DocContext| (c.top_site.serialize(), c.origin.serialize());
        assert_eq!(p.visited.get(&key(&a)).map(VecDeque::len), Some(1));
        // Otro sitio no se entera de que el usuario estuvo alli.
        assert!(!p.visited.contains_key(&key(&b)));
        for i in 0..MAX_VISITED + 10 {
            p.visited(&a, &Url::parse(&format!("https://destino.example/{i}")).unwrap());
        }
        assert_eq!(p.visited[&key(&a)].len(), MAX_VISITED);
        p.clear_visited();
        assert!(p.visited.is_empty());
    }
}
