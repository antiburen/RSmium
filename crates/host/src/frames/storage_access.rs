//! Cookies de terceros en los documentos: Storage Access API, particion de `localStorage` y el
//! contexto de cookies de cada documento.
//!
//! Lo que un marco de otro sitio puede usar lo decide siempre el navegador: el renderer solo
//! pide. Un documento obtiene acceso a sus cookies sin particionar si el usuario dio una
//! excepcion al sitio de nivel superior o si pidio acceso (`requestStorageAccess`) y el usuario
//! lo concedio para el par (sitio incrustado, sitio de nivel superior). La primera vez hace
//! falta un gesto del usuario en el propio marco y se le pregunta; la decision se recuerda.

use crate::host::{DocContext, NetContext, PageEvent, PageState, Processes};
use rsm_net::cookies::{CookieContext, CookieJar, SameSiteContext, SiteRule};
use rsm_protocol::{DocumentId, PageId, RequestId, StorageOp, ToRenderer, limits, sandbox};
use rsm_url::{Origin, Site, Url};

/// Peticiones con `keepalive` de un documento retirado, y sus cuerpos en total (los topes del
/// estandar).
pub(crate) const KEEPALIVE_REQUESTS: usize = 16;
pub(crate) const KEEPALIVE_BYTES: usize = 64 << 10;

/// Documento recien retirado de una pagina que sigue en el mismo renderer. Sus ultimas
/// escrituras de cookies y almacenamiento (las de sus oyentes de `pagehide` y `unload` y las que
/// el renderer tenia en cola) llegan despues de que la pagina pase al documento nuevo: se
/// aplican con lo que el navegador sabia de el, nunca con lo del nuevo.
///
/// Solo escrituras (ni lecturas, ni mensajes, ni IndexedDB) y las peticiones que su script pidio
/// con `keepalive` (`sendBeacon`), solo de ese documento y de ese renderer, hasta
/// [`limits::MAX_RETIRED_WRITES`], [`KEEPALIVE_REQUESTS`] y [`KEEPALIVE_BYTES`] y durante el plazo
/// que se le da a un proceso sin CPU antes de darlo por perdido (`HostConfig::hang_cap`): un equipo
/// cargado no se lleva lo que la pagina guardaba al irse. Y hasta que llegue el primer mensaje del documento nuevo: el renderer envia todo lo del viejo
/// antes. Es lo que ese mismo renderer podia hacer mientras el documento vivia.
pub(crate) struct Retired {
    data_blocked: bool,
    doc: DocumentId,
    host: u32,
    ctx: DocContext,
    cross: bool,
    access: bool,
    partition: String,
    /// El `sessionStorage` de su pestana.
    session: Option<std::sync::Arc<crate::storage::LocalStorage>>,
    /// Sus cabeceras `Content-Security-Policy` (para `connect-src` de sus ultimas peticiones).
    csp: Vec<String>,
    left: usize,
    /// Peticiones y bytes de cuerpo con `keepalive` que aun admite.
    beacons: usize,
    beacon_bytes: usize,
    until: std::time::Instant,
}

impl Retired {
    /// Admite una peticion con `keepalive` de `size` bytes del documento `doc` desde `host` y la
    /// descuenta: su contexto y si tenia acceso a sus cookies sin particionar.
    pub(crate) fn keepalive(&mut self, host: u32, doc: DocumentId, size: usize) -> Option<(&DocContext, bool, &[String])> {
        if self.doc != doc || self.host != host || std::time::Instant::now() >= self.until || self.beacons == 0 || size > self.beacon_bytes {
            return None;
        }
        self.beacons -= 1;
        self.beacon_bytes -= size;
        Some((&self.ctx, self.access, &self.csp))
    }
}

/// Retira el documento actual de `p` (se queda sin contexto) y devuelve lo que hace falta para
/// sus ultimas escrituras. `cross`: la pagina es un marco con otro sitio por medio.
/// `csp`: las cabeceras `Content-Security-Policy` del documento que se retira. `window`: el plazo.
pub(crate) fn retire(p: &mut PageState, cross: bool, csp: Vec<String>, window: std::time::Duration) -> Option<Retired> {
    let access = has_access(p);
    let ctx = p.ctx.take()?;
    let partition = storage_partition(&ctx, &p.net);
    Some(Retired {
        data_blocked: p.data_blocked,
        doc: p.doc,
        host: p.host,
        ctx,
        cross,
        access,
        partition,
        session: p.session_storage.clone(),
        csp,
        left: limits::MAX_RETIRED_WRITES,
        beacons: KEEPALIVE_REQUESTS,
        beacon_bytes: KEEPALIVE_BYTES,
        until: std::time::Instant::now() + window,
    })
}

/// Escritura del documento retirado `doc` de `p` desde el renderer `host`. Lo demas, o fuera de
/// plazo o de presupuesto, se ignora.
pub(crate) fn retired_write(p: &mut PageState, host: u32, doc: DocumentId, m: &rsm_protocol::ToBrowser) {
    if let Some(r) = p.retired.as_mut() {
        write(r, &p.net, host, doc, m);
    }
}

/// Paginas cerradas que pueden enviar aun lo de su documento retirado: el renderer corre sus
/// oyentes de salida tras cerrarlas. Como mucho [`MAX_CLOSED`], cada una solo desde su renderer
/// y con los topes y el plazo de [`Retired`].
#[derive(Default)]
pub(crate) struct ClosedPages(std::collections::VecDeque<(PageId, NetContext, Retired)>);

/// Paginas cerradas que se recuerdan a la vez; las mas antiguas se olvidan.
pub(crate) const MAX_CLOSED: usize = 32;

impl ClosedPages {
    /// Recuerda el documento de `p`, que se cierra. `cross`: un marco con otro sitio por medio.
    pub(crate) fn add(&mut self, page: PageId, p: &mut PageState, cross: bool, window: std::time::Duration) {
        let now = std::time::Instant::now();
        self.0.retain(|c| c.2.until > now && c.0 != page);
        let csp = p.tree.csp.clone();
        if let Some(r) = retire(p, cross, csp, window) {
            if self.0.len() == MAX_CLOSED {
                self.0.pop_front();
            }
            self.0.push_back((page, p.net.clone(), r));
        }
    }

    /// Olvida las del perfil (se cerro o se borraron sus datos): ya no envian nada.
    pub(crate) fn forget(&mut self, incognito: bool) {
        self.0.retain(|c| c.1.incognito != incognito);
    }

    /// Las del perfil cuyo origen cumple `goes` ya no envian nada: se acaban de borrar sus datos.
    pub(crate) fn forget_origins(&mut self, incognito: bool, goes: impl Fn(&str) -> bool) {
        self.0.retain(|c| c.1.incognito != incognito || !goes(&c.2.ctx.origin.serialize()));
    }

    /// El documento retirado de la pagina cerrada `page`, si es de `host` y sigue en plazo.
    pub(crate) fn get(&mut self, host: u32, page: PageId) -> Option<(&NetContext, &mut Retired)> {
        let now = std::time::Instant::now();
        self.0.iter_mut().find(|c| c.0 == page && c.2.host == host && c.2.until > now).map(|c| (&c.1, &mut c.2))
    }

    /// Escritura de la pagina cerrada `page` (ver [`retired_write`]).
    pub(crate) fn write(&mut self, host: u32, page: PageId, doc: DocumentId, m: &rsm_protocol::ToBrowser) {
        if let Some((net, r)) = self.get(host, page) {
            write(r, net, host, doc, m);
        }
    }
}

fn write(r: &mut Retired, net: &NetContext, host: u32, doc: DocumentId, m: &rsm_protocol::ToBrowser) {
    use rsm_protocol::ToBrowser as B;
    if r.doc != doc || r.host != host || r.left == 0 || std::time::Instant::now() >= r.until {
        return;
    }
    match m {
        B::SetCookie { line, .. } => {
            r.left -= 1;
            if let Some(url) = r.ctx.network_url() {
                let same_site = if r.cross { SameSiteContext::CrossSite } else { SameSiteContext::SameSite };
                let cc = CookieContext { url: &url, top_level_site: &r.ctx.top_site, same_site, http_api: false, storage_access: r.access };
                net.client.cookies().set_from_script(&cc, line);
            }
        }
        B::SessionStorage { op: op @ (StorageOp::Set { .. } | StorageOp::Remove { .. } | StorageOp::Clear {}), .. } => {
            r.left -= 1;
            if let Some(store) = &r.session
                && !r.ctx.origin.is_opaque()
                && !r.data_blocked
            {
                let _ = store.apply("", &r.ctx.origin.serialize(), op);
            }
        }
        B::Storage { op: op @ (StorageOp::Set { .. } | StorageOp::Remove { .. } | StorageOp::Clear {}), .. } => {
            r.left -= 1;
            if !r.ctx.origin.is_opaque() && !r.data_blocked {
                let _ = net.storage.apply(&r.partition, &r.ctx.origin.serialize(), op);
            }
        }
        _ => {}
    }
}

/// El documento actual de la pagina tiene acceso concedido a sus cookies sin particionar
/// (y el usuario no lo ha revocado desde entonces).
pub(crate) fn has_access(p: &PageState) -> bool {
    let Some(c) = p.ctx.as_ref().filter(|_| p.storage_access == Some(p.doc)) else { return false };
    p.net.client.cookies().storage_access(&Site::from_origin(&c.origin), &c.top_site) == Some(true)
}

/// Contexto de cookies de `document.cookie` del documento de `p` en `url`.
pub(crate) fn script_cookies<'a>(p: &PageState, c: &'a DocContext, url: &'a Url, cross: bool) -> CookieContext<'a> {
    let same_site = if cross { SameSiteContext::CrossSite } else { SameSiteContext::SameSite };
    CookieContext { url, top_level_site: &c.top_site, same_site, http_api: false, storage_access: has_access(p) }
}

/// Particion de `localStorage` de un documento: su sitio de nivel superior, salvo en un marco de
/// otro sitio de una pagina con excepcion de cookies de terceros, que usa la suya propia.
pub(crate) fn storage_partition(ctx: &DocContext, net: &NetContext) -> String {
    partition_of(&ctx.origin, &ctx.top_site, net)
}

/// La de un documento de `origin` bajo el sitio `top_site`.
pub(crate) fn partition_of(origin: &Origin, top_site: &Site, net: &NetContext) -> String {
    let own = Site::from_origin(origin);
    if !own.is_opaque() && own != *top_site && net.client.cookies().third_party_allowed(top_site) {
        return own.serialize();
    }
    top_site.serialize()
}

/// Como se guardan entre los permisos del perfil (solo el normal: lo de incognito acaba con la
/// sesion): `3pc:<sitio>` es una excepcion de cookies de terceros y `saa:<incrustado> <sitio>`,
/// la decision sobre el acceso al almacenamiento del par.
pub const EXCEPTION_KIND: u32 = 31;
pub const ACCESS_KIND: u32 = 32;
pub const EXCEPTION_PREFIX: &str = "3pc:";
pub const ACCESS_PREFIX: &str = "saa:";

/// `ck:<dominio>` es la regla del usuario para las cookies y datos de un sitio: bloquear o
/// permitir (bit 0) con `RULE_KIND`, borrar al cerrar con `RULE_CLEAR_KIND`.
pub const RULE_KIND: u32 = 33;
pub const RULE_CLEAR_KIND: u32 = 34;
pub const RULE_PREFIX: &str = "ck:";

/// Los sitios sin regla se borran al cerrar (desactivado sin la clave).
pub const CLEAR_ON_EXIT_KEY: &str = "sistema:borrar-al-cerrar";

pub fn clear_on_exit_setting(permissions: &[(String, u32)]) -> bool {
    permissions.iter().any(|(k, v)| k == CLEAR_ON_EXIT_KEY && *v == 1)
}

pub fn set_clear_on_exit_setting(permissions: &mut Vec<(String, u32)>, on: bool) {
    permissions.retain(|(k, _)| k != CLEAR_ON_EXIT_KEY);
    if on {
        permissions.push((CLEAR_ON_EXIT_KEY.into(), 1));
    }
}

/// Que se hace con las cookies de terceros: sin la clave, bloquearlas en todo (como Chrome).
pub const THIRD_PARTY_KEY: &str = "sistema:cookies-terceros";
pub const THIRD_PARTY_BLOCK: u32 = 0;
pub const THIRD_PARTY_BLOCK_INCOGNITO: u32 = 1;
pub const THIRD_PARTY_ALLOW: u32 = 2;

pub fn third_party_setting(permissions: &[(String, u32)]) -> u32 {
    permissions.iter().find(|(k, _)| k == THIRD_PARTY_KEY).map_or(THIRD_PARTY_BLOCK, |(_, v)| *v)
}

pub fn set_third_party_setting(permissions: &mut Vec<(String, u32)>, v: u32) {
    permissions.retain(|(k, _)| k != THIRD_PARTY_KEY);
    if v != THIRD_PARTY_BLOCK {
        permissions.push((THIRD_PARTY_KEY.into(), v));
    }
}

/// Aplica el ajuste al almacen de cookies del perfil normal o del de incognito.
pub fn apply_third_party(permissions: &[(String, u32)], jar: &CookieJar, incognito: bool) {
    let v = third_party_setting(permissions);
    jar.set_block_third_party(v != THIRD_PARTY_ALLOW && (incognito || v != THIRD_PARTY_BLOCK_INCOGNITO));
}

/// Anota en el perfil la regla de `host` (o su retirada).
pub fn remember_rule(permissions: &mut Vec<(String, u32)>, host: &str, rule: Option<SiteRule>) {
    let key = format!("{RULE_PREFIX}{host}");
    permissions.retain(|(k, _)| *k != key);
    if let Some(rule) = rule {
        let v = match rule {
            SiteRule::Block => RULE_KIND << 1,
            SiteRule::Allow => (RULE_KIND << 1) | 1,
            SiteRule::ClearOnExit => (RULE_CLEAR_KIND << 1) | 1,
        };
        permissions.push((key, v));
    }
}

/// La regla guardada con el valor `v`, si lo es.
fn stored_rule(v: u32) -> Option<SiteRule> {
    match v >> 1 {
        RULE_KIND => Some(if v & 1 == 1 { SiteRule::Allow } else { SiteRule::Block }),
        RULE_CLEAR_KIND => Some(SiteRule::ClearOnExit),
        _ => None,
    }
}

/// Sitio a partir de su serializacion guardada, si es la de un sitio HTTP(S).
pub fn parse_site(s: &str) -> Option<Site> {
    let u = Url::parse(s).ok().filter(|u| matches!(u.scheme(), "http" | "https"))?;
    Some(Site::from_url(&u)).filter(|site| site.serialize() == s)
}

/// Lo que guarda el perfil, cargado en el almacen de cookies.
pub fn load(permissions: &[(String, u32)], jar: &CookieJar) {
    jar.set_clear_by_default(clear_on_exit_setting(permissions));
    for (key, v) in permissions {
        if let Some(site) = key.strip_prefix(EXCEPTION_PREFIX).filter(|_| v >> 1 == EXCEPTION_KIND).and_then(parse_site) {
            jar.allow_third_party(&site, true);
        } else if let (Some(host), Some(rule)) = (key.strip_prefix(RULE_PREFIX), stored_rule(*v)) {
            jar.set_site_rule(host, Some(rule));
        } else if let Some((e, t)) = key.strip_prefix(ACCESS_PREFIX).filter(|_| v >> 1 == ACCESS_KIND).and_then(|k| k.split_once(' '))
            && let (Some(e), Some(t)) = (parse_site(e), parse_site(t))
        {
            jar.set_storage_access(&e, &t, Some(v & 1 == 1));
        }
    }
}

/// Anota en el perfil la excepcion de `site` (o su retirada).
pub fn remember_exception(permissions: &mut Vec<(String, u32)>, site: &Site, allow: bool) {
    let key = format!("{EXCEPTION_PREFIX}{}", site.serialize());
    permissions.retain(|(k, _)| *k != key);
    if allow && !site.is_opaque() {
        permissions.push((key, (EXCEPTION_KIND << 1) | 1));
    }
}

/// Anota en el perfil la decision sobre el acceso de `embedded` dentro de `top` (o la olvida).
pub fn remember_access(permissions: &mut Vec<(String, u32)>, embedded: &Site, top: &Site, decision: Option<bool>) {
    let key = format!("{ACCESS_PREFIX}{} {}", embedded.serialize(), top.serialize());
    permissions.retain(|(k, _)| *k != key);
    if let Some(g) = decision.filter(|_| !embedded.is_opaque() && !top.is_opaque()) {
        permissions.push((key, (ACCESS_KIND << 1) | u32::from(g)));
    }
}

/// La clave es una excepcion de cookies o una decision de acceso al almacenamiento.
pub fn is_cookie_setting(key: &str) -> bool {
    key.starts_with(EXCEPTION_PREFIX) || key.starts_with(ACCESS_PREFIX) || key.starts_with(RULE_PREFIX)
}

impl Processes {
    /// Contesta lo que el documento de `page` ve en `document.cookie`. Siempre hay respuesta, que
    /// su renderer la espera parado: vacia si la pagina o el documento ya no estan (`current`).
    pub(crate) fn send_cookies(&mut self, host: u32, page: PageId, request: RequestId, current: bool) {
        let cross = current && self.cross_site(page);
        let cookies = self.pages.get(&page).filter(|p| current && !p.data_blocked).and_then(|p| {
            let c = p.ctx.as_ref()?;
            let url = c.network_url()?;
            p.net.client.cookies().cookie_header(&script_cookies(p, c, &url, cross))
        });
        let _ = self.send(host, ToRenderer::CookieReply { page, request, cookies: cookies.unwrap_or_default() });
    }

    /// `document.requestStorageAccess()` de un marco. Responde al momento salvo si hay que
    /// preguntar al usuario: entonces avisa a la interfaz y espera a `storage_access_reply`.
    pub(crate) fn on_storage_access_request(&mut self, page: PageId, request: RequestId, top: PageId, out: &mut Vec<PageEvent>) {
        let granted = self.storage_access_decision(page, request, top, out);
        if let Some(g) = granted {
            self.send_page(page, ToRenderer::PermissionReply { page, request, granted: Some(g) });
        }
    }

    fn storage_access_decision(&mut self, page: PageId, request: RequestId, top: PageId, out: &mut Vec<PageEvent>) -> Option<bool> {
        let flags = self.frame_sandbox(page);
        let cross = self.cross_site(page);
        let p = self.pages.get_mut(&page)?;
        let Some(c) = p.ctx.as_ref().filter(|c| !c.origin.is_opaque()) else { return Some(false) };
        // Un marco aislado solo puede pedirlo con `allow-storage-access-by-user-activation`.
        if flags & sandbox::ON != 0 && !sandbox::allows(flags, sandbox::STORAGE_ACCESS_BY_USER) {
            return Some(false);
        }
        let url = c.network_url()?;
        let jar = p.net.client.cookies();
        let probe = CookieContext { url: &url, top_level_site: &c.top_site, same_site: SameSiteContext::CrossSite, http_api: false, storage_access: false };
        // Mismo sitio, o cookies de terceros ya permitidas aqui: no hay nada que conceder.
        if !cross || !jar.blocks(&probe) {
            return Some(true);
        }
        let embedded = Site::from_origin(&c.origin);
        match jar.storage_access(&embedded, &c.top_site) {
            Some(true) => {
                p.storage_access = Some(p.doc);
                Some(true)
            }
            Some(false) => Some(false),
            None => {
                // Preguntar exige un gesto reciente en el propio marco, y una pregunta a la vez.
                let gesture = p.last_input.is_some_and(|t| t.elapsed() < self.cfg.user_activation);
                let busy = p.saa_prompt.is_some_and(|(_, doc)| doc == p.doc);
                if !gesture || busy {
                    return Some(false);
                }
                let origin = c.origin.clone();
                p.saa_prompt = Some((request, p.doc));
                out.push(PageEvent::StorageAccess { page: top, frame: page, request, origin });
                None
            }
        }
    }

    /// Respuesta del usuario a la pregunta de acceso al almacenamiento de `page`. `None` si la
    /// cerro sin decidir: se deniega sin recordarlo. Devuelve el par (sitio incrustado, sitio de
    /// nivel superior) cuya decision quedo recordada, para guardarla en el perfil.
    pub fn storage_access_reply(&mut self, page: PageId, request: RequestId, decision: Option<bool>) -> Option<(Site, Site)> {
        let p = self.pages.get_mut(&page)?;
        // Solo cuenta la respuesta a la pregunta pendiente del documento que la hizo.
        let (_, doc) = p.saa_prompt.filter(|&(req, doc)| req == request && doc == p.doc)?;
        p.saa_prompt = None;
        let c = p.ctx.as_ref()?;
        let pair = (Site::from_origin(&c.origin), c.top_site.clone());
        if let Some(g) = decision {
            p.net.client.cookies().set_storage_access(&pair.0, &pair.1, Some(g));
            if g {
                p.storage_access = Some(doc);
            }
        }
        self.send_page(page, ToRenderer::PermissionReply { page, request, granted: Some(decision == Some(true)) });
        decision.map(|_| pair)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn site(s: &str) -> Site {
        Site::from_url(&Url::parse(s).unwrap())
    }

    #[test]
    fn profile_keys_roundtrip() {
        let (blog, login, cdn) = (site("https://blog.example/"), site("http://127.0.0.2:8080/"), site("https://cdn.example/"));
        let mut perms = vec![("https://blog.example".to_string(), 1u32), ("js:*".to_string(), 60)];
        remember_exception(&mut perms, &blog, true);
        remember_access(&mut perms, &login, &blog, Some(true));
        remember_access(&mut perms, &cdn, &blog, Some(false));
        // Claves ajenas o mal formadas no cargan nada.
        perms.push(("3pc:no es un sitio".into(), EXCEPTION_KIND << 1 | 1));
        perms.push(("saa:https://a.example".into(), ACCESS_KIND << 1 | 1));
        perms.push(("3pc:https://www.blog.example".into(), EXCEPTION_KIND << 1 | 1));
        let jar = CookieJar::new(true);
        load(&perms, &jar);
        assert_eq!(jar.third_party_exceptions(), vec!["https://blog.example".to_string()]);
        assert_eq!(jar.storage_access(&login, &blog), Some(true));
        assert_eq!(jar.storage_access(&cdn, &blog), Some(false));
        assert_eq!(jar.storage_access_decisions().len(), 2);
        // Reglas por sitio y ajuste de cookies de terceros.
        remember_rule(&mut perms, "a.example", Some(SiteRule::Block));
        remember_rule(&mut perms, "b.example", Some(SiteRule::Allow));
        remember_rule(&mut perms, "b.example", None);
        let other = CookieJar::new(true);
        load(&perms, &other);
        assert_eq!(other.site_rules(), vec![("a.example".to_string(), SiteRule::Block)]);
        assert!(!other.clears_by_default());
        // Los tres valores vuelven tal cual, y el ajuste general con ellos.
        remember_rule(&mut perms, "b.example", Some(SiteRule::Allow));
        remember_rule(&mut perms, "c.example", Some(SiteRule::ClearOnExit));
        set_clear_on_exit_setting(&mut perms, true);
        let third = CookieJar::new(true);
        load(&perms, &third);
        let rules = [("a.example", SiteRule::Block), ("b.example", SiteRule::Allow), ("c.example", SiteRule::ClearOnExit)];
        assert_eq!(third.site_rules(), rules.map(|(h, r)| (h.to_string(), r)));
        assert!(third.clears_by_default());
        set_clear_on_exit_setting(&mut perms, false);
        remember_rule(&mut perms, "b.example", None);
        remember_rule(&mut perms, "c.example", None);
        assert!(perms.iter().any(|p| is_cookie_setting(&p.0) && p.0 == "ck:a.example"));
        remember_rule(&mut perms, "a.example", None);
        for (v, normal, incognito) in [(THIRD_PARTY_BLOCK, true, true), (THIRD_PARTY_BLOCK_INCOGNITO, false, true), (THIRD_PARTY_ALLOW, false, false)] {
            set_third_party_setting(&mut perms, v);
            apply_third_party(&perms, &other, false);
            assert_eq!(other.blocks_third_party(), normal, "{v}");
            apply_third_party(&perms, &other, true);
            assert_eq!(other.blocks_third_party(), incognito, "{v}");
        }
        set_third_party_setting(&mut perms, THIRD_PARTY_BLOCK);
        remember_exception(&mut perms, &blog, false);
        remember_access(&mut perms, &login, &blog, None);
        assert_eq!(perms.iter().filter(|(k, _)| is_cookie_setting(k)).count(), 4);
        perms.retain(|(k, _)| !is_cookie_setting(k));
        assert_eq!(perms.len(), 2);
    }
}
