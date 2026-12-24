//! Cookies segun RFC 6265bis: analisis de `Set-Cookie`, almacen con limites, SameSite,
//! prefijos `__Secure-`/`__Host-`, rechazo de sufijos publicos y bloqueo de terceros.
//!
//! Las cookies de terceros se bloquean salvo tres casos: las particionadas (CHIPS, atributo
//! `Partitioned`), que se guardan con el sitio de nivel superior como clave y solo se ven en
//! el; los sitios de nivel superior a los que el usuario dio una excepcion, y los documentos
//! que obtuvieron acceso con la Storage Access API (`CookieContext::storage_access`).

use crate::cookie_watch::Watchers;
use crate::held::{Gone, Keep};
use crate::time;
use rsm_url::{Host, Site, Url};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Arc, Mutex};

/// Bytes maximos de nombre + valor.
pub const MAX_NAME_VALUE: usize = 4096;
/// Bytes maximos del valor de un atributo.
pub const MAX_ATTRIBUTE_VALUE: usize = 1024;
/// Cookies maximas por dominio registrable (como Chromium).
pub const MAX_PER_SITE: usize = 180;
/// Cookies maximas en total.
pub const MAX_TOTAL: usize = 3000;
/// Caducidad maxima: 400 dias.
pub const MAX_AGE_SECS: i64 = 400 * 24 * 3600;
/// Cabeceras `Set-Cookie` que se procesan por respuesta.
pub const MAX_SET_COOKIE_PER_RESPONSE: usize = 128;
/// Bytes maximos de una linea `Set-Cookie`.
const MAX_SET_COOKIE_LINE: usize = 8192;
/// Bytes (nombre + valor) de las cookies particionadas de un sitio en una particion (como Chrome).
pub const MAX_PARTITION_BYTES: usize = 10 * 1024;
/// Excepciones de sitio y decisiones de acceso al almacenamiento que se recuerdan.
pub const MAX_EXCEPTIONS: usize = 10_000;
/// Sitios de nivel superior y sitios de terceros por cada uno que se anotan como bloqueados.
const MAX_BLOCKED_TOPS: usize = 512;
const MAX_BLOCKED_PER_TOP: usize = 64;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameSite {
    Strict,
    Lax,
    None,
    /// Sin atributo: se trata como Lax.
    Default,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Cookie {
    pub name: String,
    pub value: String,
    /// Dominio canonico, sin punto inicial.
    pub domain: String,
    pub host_only: bool,
    pub path: String,
    /// Segundos Unix; `None` = cookie de sesion.
    pub expires: Option<i64>,
    pub secure: bool,
    pub http_only: bool,
    pub same_site: SameSite,
    pub creation: i64,
    pub last_access: i64,
    /// Clave de particion (CHIPS): sitio de nivel superior serializado. `None` sin particion.
    pub partition: Option<String>,
    /// Orden de creacion para desempatar.
    seq: u64,
}

/// Contexto SameSite de una peticion.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SameSiteContext {
    /// Peticion del mismo sitio: se envian todas.
    SameSite,
    /// Navegacion de nivel superior entre sitios con metodo seguro: Lax y None.
    LaxNavigation,
    /// Entre sitios: solo None.
    CrossSite,
}

/// Datos de la peticion que deciden que cookies se leen o se guardan.
#[derive(Debug, Clone)]
pub struct CookieContext<'a> {
    pub url: &'a Url,
    pub top_level_site: &'a Site,
    pub same_site: SameSiteContext,
    /// `true` para HTTP; `false` para `document.cookie` (no ve ni crea HttpOnly).
    pub http_api: bool,
    /// El documento obtuvo acceso a las cookies sin particionar de este sitio (Storage Access
    /// API). Lo decide el navegador, nunca el renderer.
    pub storage_access: bool,
}

fn is_secure_url(url: &Url) -> bool {
    url.origin().is_potentially_trustworthy()
}

fn canonical_host(url: &Url) -> Option<String> {
    match url.host()? {
        Host::Domain(d) => Some(d.to_ascii_lowercase()),
        Host::Ipv4(ip) => Some(ip.to_string()),
        Host::Ipv6(ip) => Some(format!("[{ip}]")),
        _ => None,
    }
}

fn is_ip_host(h: &str) -> bool {
    h.starts_with('[') || h.parse::<std::net::Ipv4Addr>().is_ok()
}

/// Coincidencia de dominio (seccion 5.1.3).
pub fn domain_match(host: &str, domain: &str) -> bool {
    if host == domain {
        return true;
    }
    !is_ip_host(host) && host.len() > domain.len() && host.ends_with(domain) && host.as_bytes()[host.len() - domain.len() - 1] == b'.'
}

/// Ruta por defecto (seccion 5.1.4).
fn default_path(url: &Url) -> String {
    let p = url.path();
    if !p.starts_with('/') {
        return "/".into();
    }
    match p.rfind('/') {
        Some(0) | None => "/".into(),
        Some(i) => p[..i].to_string(),
    }
}

/// Coincidencia de ruta (seccion 5.1.4).
pub fn path_match(req_path: &str, cookie_path: &str) -> bool {
    req_path == cookie_path || (req_path.starts_with(cookie_path) && (cookie_path.ends_with('/') || req_path.as_bytes().get(cookie_path.len()) == Some(&b'/')))
}

#[derive(Debug, Default)]
struct Parsed {
    name: String,
    value: String,
    expires: Option<i64>,
    max_age: Option<i64>,
    domain: Option<String>,
    path: Option<String>,
    secure: bool,
    http_only: bool,
    same_site: Option<SameSite>,
    partitioned: bool,
}

fn trim_wsp(s: &str) -> &str {
    s.trim_matches([' ', '\t'])
}

/// Analisis de `Set-Cookie` (seccion 5.6). `None` si la cookie debe ignorarse.
fn parse_set_cookie(line: &str, now: i64) -> Option<Parsed> {
    if line.len() > MAX_SET_COOKIE_LINE {
        return None;
    }
    if line.chars().any(|c| (c < ' ' && c != '\t') || c == '\x7f') {
        return None;
    }
    let (nv, attrs) = match line.find(';') {
        Some(i) => (&line[..i], &line[i + 1..]),
        None => (line, ""),
    };
    let (name, value) = match nv.find('=') {
        Some(i) => (trim_wsp(&nv[..i]), trim_wsp(&nv[i + 1..])),
        None => ("", trim_wsp(nv)),
    };
    if (name.is_empty() && value.is_empty()) || name.len() + value.len() > MAX_NAME_VALUE {
        return None;
    }
    let mut p = Parsed { name: name.into(), value: value.into(), ..Default::default() };
    for av in attrs.split(';') {
        let (k, v) = match av.find('=') {
            Some(i) => (trim_wsp(&av[..i]), trim_wsp(&av[i + 1..])),
            None => (trim_wsp(av), ""),
        };
        if v.len() > MAX_ATTRIBUTE_VALUE {
            continue;
        }
        match k.to_ascii_lowercase().as_str() {
            "expires" => {
                if let Some(t) = time::parse_cookie_date(v) {
                    p.expires = Some(t);
                }
            }
            "max-age" => {
                let ok = v.starts_with(|c: char| c.is_ascii_digit() || c == '-') && v.chars().skip(1).all(|c| c.is_ascii_digit());
                if ok {
                    let secs = v.parse::<i64>().unwrap_or(if v.starts_with('-') { i64::MIN } else { i64::MAX });
                    p.max_age = Some(if secs <= 0 { i64::MIN } else { now.saturating_add(secs) });
                }
            }
            "domain" => {
                if !v.is_empty() {
                    p.domain = Some(v.trim_start_matches('.').to_ascii_lowercase());
                }
            }
            "path" => {
                p.path = if v.starts_with('/') { Some(v.into()) } else { None };
            }
            "secure" => p.secure = true,
            "httponly" => p.http_only = true,
            "partitioned" => p.partitioned = true,
            "samesite" => {
                p.same_site = Some(match v.to_ascii_lowercase().as_str() {
                    "strict" => SameSite::Strict,
                    "lax" => SameSite::Lax,
                    "none" => SameSite::None,
                    _ => SameSite::Default,
                })
            }
            _ => {}
        }
    }
    Some(p)
}

#[derive(Debug, Default)]
struct Store {
    cookies: Vec<Cookie>,
    seq: u64,
    dirty: bool,
    /// Con `Some`, retenido: lo que se borre se apunta (ver [`crate::held`]).
    held: Option<Vec<Gone>>,
}

impl Store {
    fn note(&mut self, gone: Gone) {
        if let Some(list) = &mut self.held {
            Gone::note(list, gone);
        }
    }
}

/// Lo que identifica una cookie, para apuntar que se borro.
fn key(name: &str, domain: &str, host_only: bool, path: &str, partition: Option<&str>) -> String {
    use crate::store::escape;
    format!("{}\t{domain}\t{}\t{}\t{}", escape(name), host_only as u8, escape(path), partition.map(escape).unwrap_or_default())
}

/// Lo que el usuario decide para las cookies y datos de un sitio.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum SiteRule {
    /// Ni se envian ni se guardan.
    Block,
    /// Se usan, tambien como tercero.
    Allow,
    /// Como permitir, pero no pasan a la siguiente sesion: se borran al cerrar.
    ClearOnExit,
}

/// Reglas del usuario por sitio (dominio en minusculas). Valen para el dominio y sus subdominios.
type SiteRules = Arc<Mutex<HashMap<String, SiteRule>>>;

/// Host de lo que el usuario escribe como sitio (`ejemplo.com`, una URL, `[*.]ejemplo.com`), o
/// `None` si no lo es.
pub fn rule_host(input: &str) -> Option<String> {
    let s = input.trim().trim_start_matches("[*.]").trim_start_matches("*.");
    let url = if s.contains("://") { Url::parse(s) } else { Url::parse(&format!("http://{s}")) };
    let url = url.ok().filter(|u| matches!(u.scheme(), "http" | "https"))?;
    canonical_host(&url).map(|h| rule_key(&h)).filter(|h| !h.is_empty() && !h.contains('*'))
}

/// Clave de una regla: en minusculas y sin el punto final (`ejemplo.com.` es el mismo sitio).
fn rule_key(host: &str) -> String {
    host.trim_end_matches('.').to_ascii_lowercase()
}

/// Almacen de cookies compartible entre hilos.
#[derive(Debug, Default)]
pub struct CookieJar {
    inner: Mutex<Store>,
    /// Bloqueo de cookies de terceros (activo por defecto).
    block_third_party: AtomicBool,
    /// Reglas por sitio de este almacen (las de incognito solo viven aqui).
    rules: SiteRules,
    /// Las del perfil normal, que incognito hereda: las propias pesan mas en el mismo dominio.
    inherited: Mutex<Option<SiteRules>>,
    /// Los sitios sin regla se borran al cerrar.
    clear_by_default: AtomicBool,
    /// Las cookies de sesion (sin caducidad) tambien se guardan: «continuar donde lo dejaste».
    keep_session: AtomicBool,
    /// Sitios de nivel superior en los que el usuario permite las cookies de terceros.
    third_party_allowed: Mutex<HashSet<String>>,
    /// Decision del usuario sobre la Storage Access API por (sitio incrustado, sitio de nivel
    /// superior), serializados.
    storage_access: Mutex<HashMap<(String, String), bool>>,
    /// Sitios de terceros cuyas cookies se bloquearon, por sitio de nivel superior (en memoria).
    blocked_log: Mutex<HashMap<String, Vec<String>>>,
    /// Quien espera saber que lo que leyo ha cambiado.
    watchers: Arc<Watchers>,
}

fn guard<T>(m: &Mutex<T>) -> std::sync::MutexGuard<'_, T> {
    m.lock().unwrap_or_else(|p| p.into_inner())
}

/// Host de un sitio serializado (`https://ejemplo.com` -> `ejemplo.com`).
fn site_host(site: &str) -> &str {
    site.split_once("://").map_or(site, |(_, h)| h)
}

pub(crate) fn registrable_or_host(host: &str) -> String {
    if is_ip_host(host) {
        return host.to_string();
    }
    rsm_url::psl::registrable_domain(host).unwrap_or(host).to_string()
}

impl CookieJar {
    pub fn new(block_third_party: bool) -> CookieJar {
        CookieJar { block_third_party: AtomicBool::new(block_third_party), ..CookieJar::default() }
    }

    /// Avisa una vez a `who` cuando pueda haber cambiado lo que ve un documento de `url`. Hay que
    /// apuntarse antes de leer. `tell` solo debe encolar el aviso: se llama con el almacen tomado.
    pub fn watch(&self, url: &Url, who: u64, tell: Box<dyn Fn() + Send>) {
        if let Some(host) = canonical_host(url) {
            self.watchers.add(registrable_or_host(&host), who, tell);
        }
    }

    /// `who` ya no espera avisos.
    pub fn unwatch(&self, who: u64) {
        self.watchers.remove(who);
    }

    /// Activa o quita el bloqueo de cookies de terceros.
    pub fn set_block_third_party(&self, block: bool) {
        if self.block_third_party.swap(block, Ordering::Relaxed) != block {
            self.watchers.all_changed();
        }
    }

    pub fn blocks_third_party(&self) -> bool {
        self.block_third_party.load(Ordering::Relaxed)
    }

    /// Pone (o con `None` quita) la regla propia de `host`.
    pub fn set_site_rule(&self, host: &str, rule: Option<SiteRule>) {
        let host = rule_key(host);
        let mut map = guard(&self.rules);
        match rule {
            Some(rule) if map.len() < MAX_EXCEPTIONS || map.contains_key(&host) => {
                map.insert(host, rule);
            }
            Some(_) => {}
            None => {
                map.remove(&host);
            }
        }
        drop(map);
        self.watchers.rules_changed();
        self.resave_session();
    }

    /// Las reglas propias, ordenadas por dominio.
    pub fn site_rules(&self) -> Vec<(String, SiteRule)> {
        let mut v: Vec<(String, SiteRule)> = guard(&self.rules).iter().map(|(h, r)| (h.clone(), *r)).collect();
        v.sort_by(|a, b| a.0.cmp(&b.0));
        v
    }

    /// Quita las reglas propias.
    pub fn clear_site_rules(&self) {
        guard(&self.rules).clear();
        self.watchers.rules_changed();
        self.resave_session();
    }

    /// Ve ademas las reglas de `parent` (el perfil normal), tambien las que se pongan despues.
    pub fn inherit_site_rules(&self, parent: &CookieJar) {
        *guard(&self.inherited) = Some(parent.rules.clone());
        parent.watchers.inherited_by(&self.watchers);
    }

    /// La regla que rige para `host`: la del dominio mas concreto que la tenga y, en el mismo, la
    /// propia antes que la heredada. Una IP solo casa consigo misma.
    pub fn site_rule(&self, host: &str) -> Option<SiteRule> {
        let key = rule_key(host);
        let parent = guard(&self.inherited).clone();
        let own = guard(&self.rules);
        let parent = parent.as_ref().map(|p| guard(p));
        let mut domain = key.as_str();
        loop {
            if let Some(rule) = own.get(domain).or_else(|| parent.as_ref().and_then(|p| p.get(domain))) {
                return Some(*rule);
            }
            match domain.split_once('.') {
                Some((_, rest)) if !is_ip_host(&key) => domain = rest,
                _ => return None,
            }
        }
    }

    fn rule_for(&self, url: &Url) -> Option<SiteRule> {
        canonical_host(url).and_then(|h| self.site_rule(&h))
    }

    /// Si las cookies de sesion pasan a la siguiente sesion, como hace Chrome con «continuar
    /// donde lo dejaste». Las de sitios que se borran al cerrar no se guardan nunca. Al apagarlo
    /// salen del disco en el siguiente guardado.
    pub fn set_keep_session(&self, on: bool) {
        self.keep_session.store(on, Ordering::Relaxed);
        self.mark_dirty();
    }

    /// Una regla cambio: puede que alguna cookie de sesion guardada ya no deba estarlo.
    fn resave_session(&self) {
        if self.keep_session.load(Ordering::Relaxed) {
            self.mark_dirty();
        }
    }

    /// Si los sitios sin regla se borran al cerrar.
    pub fn set_clear_by_default(&self, on: bool) {
        self.clear_by_default.store(on, Ordering::Relaxed);
        self.watchers.all_changed();
        self.resave_session();
    }

    pub fn clears_by_default(&self) -> bool {
        self.clear_by_default.load(Ordering::Relaxed)
    }

    /// Si hay algo que borrar al cerrar: el ajuste o alguna regla.
    pub fn clears_anything(&self) -> bool {
        self.clears_by_default() || self.site_rules().iter().any(|r| r.1 == SiteRule::ClearOnExit)
    }

    /// Los datos de `host` no pasan a la siguiente sesion: por su regla o, sin ella, por el
    /// ajuste.
    pub fn clears_on_exit(&self, host: &str) -> bool {
        self.site_rule(host).map_or_else(|| self.clears_by_default(), |r| r == SiteRule::ClearOnExit)
    }

    /// Borra las cookies que no pasan a la siguiente sesion, como Chrome
    /// (`ShouldDeleteCookieOnExit`): las de un host que se borra, salvo que un sitio permitido
    /// tambien las reciba, y las particionadas en un sitio que se borra. Devuelve cuantas.
    pub fn clear_on_exit(&self) -> usize {
        let goes = self.leaving();
        let mut st = self.lock();
        let before = st.cookies.len();
        st.cookies.retain(|c| !goes(c));
        let removed = before - st.cookies.len();
        if removed > 0 {
            st.dirty = true;
            self.watchers.all_changed();
        }
        removed
    }

    /// Que cookies no pasan a la siguiente sesion, con las reglas de ahora.
    fn leaving(&self) -> impl Fn(&Cookie) -> bool + '_ {
        let rules = self.site_rules();
        let goes = move |domain: &str, host_only: bool| {
            let rule = self.site_rule(domain);
            let mut clear = match rule {
                Some(SiteRule::ClearOnExit) => true,
                Some(SiteRule::Block) => false,
                Some(SiteRule::Allow) => return false,
                None if self.clears_by_default() => true,
                None => return false,
            };
            // Las reglas de los subdominios que reciben una cookie de dominio.
            for (host, rule) in &rules {
                if host == domain || (!host_only && domain_match(host, domain)) {
                    match rule {
                        SiteRule::Allow => return false,
                        SiteRule::ClearOnExit => clear = true,
                        SiteRule::Block => {}
                    }
                }
            }
            clear
        };
        move |c: &Cookie| goes(&c.domain, c.host_only) || c.partition.as_deref().is_some_and(|p| goes(site_host(p), true))
    }

    /// Excepcion del usuario: en las paginas de `top_level_site` los marcos y recursos de
    /// otros sitios usan sus cookies (las `SameSite=None`), o dejan de usarlas.
    pub fn allow_third_party(&self, top_level_site: &Site, allow: bool) {
        if top_level_site.is_opaque() {
            return;
        }
        let mut set = guard(&self.third_party_allowed);
        let key = top_level_site.serialize();
        if allow && set.len() < MAX_EXCEPTIONS {
            guard(&self.blocked_log).remove(&key);
            set.insert(key);
        } else {
            set.remove(&key);
        }
        drop(set);
        self.watchers.all_changed();
    }

    /// Las paginas de ese sitio tienen la excepcion.
    pub fn third_party_allowed(&self, top_level_site: &Site) -> bool {
        guard(&self.third_party_allowed).contains(&top_level_site.serialize())
    }

    /// Sitios de nivel superior con excepcion, serializados y ordenados.
    pub fn third_party_exceptions(&self) -> Vec<String> {
        let mut v: Vec<String> = guard(&self.third_party_allowed).iter().cloned().collect();
        v.sort();
        v
    }

    /// Quita todas las excepciones.
    pub fn clear_third_party_exceptions(&self) {
        guard(&self.third_party_allowed).clear();
        self.watchers.all_changed();
    }

    /// Lo que decidio el usuario sobre el acceso de `embedded` a sus cookies dentro de `top`
    /// (Storage Access API). `None` si nunca se le pregunto.
    pub fn storage_access(&self, embedded: &Site, top: &Site) -> Option<bool> {
        guard(&self.storage_access).get(&(embedded.serialize(), top.serialize())).copied()
    }

    /// Recuerda (o con `None` olvida) la decision del usuario para el par.
    pub fn set_storage_access(&self, embedded: &Site, top: &Site, decision: Option<bool>) {
        if embedded.is_opaque() || top.is_opaque() {
            return;
        }
        let mut map = guard(&self.storage_access);
        let key = (embedded.serialize(), top.serialize());
        match decision {
            Some(g) if map.len() < MAX_EXCEPTIONS || map.contains_key(&key) => {
                map.insert(key, g);
            }
            Some(_) => {}
            None => {
                map.remove(&key);
            }
        }
        drop(map);
        self.watchers.all_changed();
    }

    /// Decisiones recordadas: (sitio incrustado, sitio de nivel superior, concedido), ordenadas.
    pub fn storage_access_decisions(&self) -> Vec<(String, String, bool)> {
        let mut v: Vec<(String, String, bool)> = guard(&self.storage_access).iter().map(|((e, t), g)| (e.clone(), t.clone(), *g)).collect();
        v.sort();
        v
    }

    /// Olvida todas las decisiones de acceso al almacenamiento.
    pub fn clear_storage_access(&self) {
        guard(&self.storage_access).clear();
        self.watchers.all_changed();
    }

    /// Sitios de terceros a los que se bloquearon cookies en paginas de `top_level_site`
    /// (los que intentaron leerlas o escribirlas, no los que no tenian ninguna).
    pub fn blocked_third_parties(&self, top_level_site: &Site) -> Vec<String> {
        guard(&self.blocked_log).get(&top_level_site.serialize()).cloned().unwrap_or_default()
    }

    /// Olvida los bloqueos anotados.
    pub fn clear_blocked_log(&self) {
        guard(&self.blocked_log).clear();
    }

    fn note_blocked(&self, ctx: &CookieContext<'_>) {
        let (top, site) = (ctx.top_level_site.serialize(), Site::from_url(ctx.url).serialize());
        let mut log = guard(&self.blocked_log);
        if !log.contains_key(&top) && log.len() >= MAX_BLOCKED_TOPS {
            return;
        }
        let list = log.entry(top).or_default();
        if !list.contains(&site) && list.len() < MAX_BLOCKED_PER_TOP {
            list.push(site);
        }
    }

    /// La peticion es de terceros y sus cookies se bloquean.
    pub fn blocks(&self, ctx: &CookieContext<'_>) -> bool {
        self.blocked(ctx)
    }

    fn lock(&self) -> std::sync::MutexGuard<'_, Store> {
        match self.inner.lock() {
            Ok(g) => g,
            Err(p) => p.into_inner(),
        }
    }

    /// `true` si la peticion es de terceros y sus cookies sin particionar se bloquean.
    fn blocked(&self, ctx: &CookieContext<'_>) -> bool {
        self.blocks_third_party()
            && !ctx.storage_access
            && Site::from_url(ctx.url) != *ctx.top_level_site
            && !self.third_party_allowed(ctx.top_level_site)
            // Una regla propia del sitio (permitir o borrar al cerrar) deja usarlas, como en
            // Chrome.
            && !matches!(self.rule_for(ctx.url), Some(SiteRule::Allow | SiteRule::ClearOnExit))
    }

    /// Guarda las cookies de una respuesta. Devuelve cuantas se aceptaron.
    pub fn store_response<'h>(&self, ctx: &CookieContext<'_>, set_cookies: impl Iterator<Item = &'h str>) -> usize {
        if self.rule_for(ctx.url) == Some(SiteRule::Block) {
            return 0;
        }
        let blocked = self.blocked(ctx);
        let now = time::now();
        let (mut accepted, mut refused) = (0, false);
        for line in set_cookies.take(MAX_SET_COOKIE_PER_RESPONSE) {
            if self.set_one(ctx, line, now, blocked, &mut refused) {
                accepted += 1;
            }
        }
        if refused {
            self.note_blocked(ctx);
        }
        accepted
    }

    /// `document.cookie = ...` (sin HttpOnly), con el contexto del documento que escribe.
    pub fn set_from_script(&self, ctx: &CookieContext<'_>, line: &str) -> bool {
        if self.rule_for(ctx.url) == Some(SiteRule::Block) {
            return false;
        }
        let ctx = CookieContext { http_api: false, ..ctx.clone() };
        let mut refused = false;
        let ok = self.set_one(&ctx, line, time::now(), self.blocked(&ctx), &mut refused);
        if refused {
            self.note_blocked(&ctx);
        }
        ok
    }

    /// Guarda una cookie. Con `blocked` solo se aceptan las particionadas; si se rechaza otra
    /// por eso, se anota en `refused`.
    fn set_one(&self, ctx: &CookieContext<'_>, line: &str, now: i64, blocked: bool, refused: &mut bool) -> bool {
        let url = ctx.url;
        if !matches!(url.scheme(), "http" | "https") {
            return false;
        }
        let Some(p) = parse_set_cookie(line, now) else { return false };
        if blocked && !p.partitioned {
            *refused = true;
            return false;
        }
        // CHIPS: solo seguras y con un sitio de nivel superior que sirva de clave.
        if p.partitioned && (!p.secure || ctx.top_level_site.is_opaque()) {
            return false;
        }
        let partition = p.partitioned.then(|| ctx.top_level_site.serialize());
        let Some(host) = canonical_host(url) else { return false };
        let secure_origin = is_secure_url(url);

        // Dominio.
        let (domain, host_only) = match &p.domain {
            Some(d) => {
                let d = match rsm_url::idna::domain_to_ascii(d, false) {
                    Ok(a) => a,
                    Err(_) => return false,
                };
                if d.is_empty() {
                    return false;
                }
                if rsm_url::psl::is_public_suffix(&d) {
                    if d == host {
                        (host.clone(), true)
                    } else {
                        return false;
                    }
                } else {
                    if !domain_match(&host, &d) {
                        return false;
                    }
                    if is_ip_host(&host) && d != host {
                        return false;
                    }
                    (d, false)
                }
            }
            None => (host.clone(), true),
        };
        let path = p.path.clone().unwrap_or_else(|| default_path(url));

        if p.secure && !secure_origin {
            return false;
        }
        if p.http_only && !ctx.http_api {
            return false;
        }
        let same_site = p.same_site.unwrap_or(SameSite::Default);
        // SameSite=None exige Secure.
        if same_site == SameSite::None && !p.secure {
            return false;
        }
        // Desde un contexto entre sitios solo se aceptan SameSite=None.
        if ctx.same_site != SameSiteContext::SameSite && same_site != SameSite::None {
            // Las navegaciones de nivel superior entre sitios si pueden fijar Lax/Default (5.7, paso 14).
            if ctx.same_site != SameSiteContext::LaxNavigation {
                return false;
            }
        }
        // Prefijos (comparacion sin distinguir mayusculas, como el borrador actual).
        let lname = p.name.to_ascii_lowercase();
        if lname.starts_with("__secure-") && !(p.secure && secure_origin) {
            return false;
        }
        if lname.starts_with("__host-") && !(p.secure && secure_origin && p.domain.is_none() && path == "/") {
            return false;
        }
        if p.name.is_empty() {
            let lv = p.value.to_ascii_lowercase();
            if lv.starts_with("__secure-") || lv.starts_with("__host-") {
                return false;
            }
        }

        let expires = match (p.max_age, p.expires) {
            (Some(t), _) => Some(t),
            (None, Some(t)) => Some(t),
            (None, None) => None,
        }
        .map(|t| t.min(now.saturating_add(MAX_AGE_SECS)));

        let gone = expires.is_some_and(|e| e <= now).then(|| Gone::One(key(&p.name, &domain, host_only, &path, partition.as_deref())));
        let mut st = self.lock();
        // Una cookie no segura no puede pisar una segura que coincida (seccion 5.7, paso 16).
        if !p.secure {
            let clash = st.cookies.iter().any(|c| {
                c.secure
                    && c.partition == partition
                    && c.name == p.name
                    && (domain_match(&domain, &c.domain) || domain_match(&c.domain, &domain))
                    && path_match(&path, &c.path)
            });
            if clash {
                return false;
            }
        }
        let mut creation = now;
        // Si cambia algo que un script pueda ver: de lo demas no se avisa a nadie.
        let mut seen = false;
        if let Some(i) =
            st.cookies.iter().position(|c| c.name == p.name && c.domain == domain && c.host_only == host_only && c.path == path && c.partition == partition)
        {
            if st.cookies[i].http_only && !ctx.http_api {
                return false;
            }
            creation = st.cookies[i].creation;
            seen = !st.cookies[i].http_only;
            st.cookies.remove(i);
            st.dirty = true;
        }
        // Los avisos salen con el almacen aun tomado: quien lea lo nuevo ya los tiene delante.
        if let Some(gone) = gone {
            // Caducada: solo sirve para borrar.
            st.note(gone);
            if seen {
                self.watchers.changed(&registrable_or_host(&domain));
            }
            return true;
        }
        seen |= !p.http_only;
        st.seq += 1;
        let seq = st.seq;
        st.cookies.push(Cookie {
            name: p.name,
            value: p.value,
            domain: domain.clone(),
            host_only,
            path,
            expires,
            secure: p.secure,
            http_only: p.http_only,
            same_site,
            creation,
            last_access: now,
            partition: partition.clone(),
            seq,
        });
        st.dirty = true;
        let (here, anywhere) = Self::enforce_limits(&mut st, &domain, partition.as_deref(), now);
        if anywhere {
            self.watchers.all_changed();
        } else if seen || here {
            self.watchers.changed(&registrable_or_host(&domain));
        }
        true
    }

    /// Limites por sitio (dentro de cada particion) y en total. Dice si se desalojo algo que un
    /// script viera, del sitio y, al pasar del total, de cualquiera.
    fn enforce_limits(st: &mut Store, domain: &str, partition: Option<&str>, now: i64) -> (bool, bool) {
        st.cookies.retain(|c| c.expires.is_none_or(|e| e > now));
        let site = registrable_or_host(domain);
        let mut same: Vec<usize> =
            (0..st.cookies.len()).filter(|&i| st.cookies[i].partition.as_deref() == partition && registrable_or_host(&st.cookies[i].domain) == site).collect();
        // Primero las no seguras, luego las menos usadas.
        same.sort_by_key(|&i| (st.cookies[i].secure, st.cookies[i].last_access, st.cookies[i].seq));
        let mut n = same.len().saturating_sub(MAX_PER_SITE);
        if partition.is_some() {
            // Las particionadas tienen ademas un tope de bytes por sitio y particion.
            let mut bytes: usize = same.iter().map(|&i| st.cookies[i].name.len() + st.cookies[i].value.len()).sum();
            for &i in &same[..n] {
                bytes -= st.cookies[i].name.len() + st.cookies[i].value.len();
            }
            while bytes > MAX_PARTITION_BYTES && n < same.len() {
                bytes -= st.cookies[same[n]].name.len() + st.cookies[same[n]].value.len();
                n += 1;
            }
        }
        let here = same[..n].iter().any(|&i| !st.cookies[i].http_only);
        let mut anywhere = false;
        if n > 0 {
            let mut drop: Vec<usize> = same[..n].to_vec();
            drop.sort_unstable_by(|a, b| b.cmp(a));
            for i in drop {
                st.cookies.remove(i);
            }
        }
        if st.cookies.len() > MAX_TOTAL {
            let mut idx: Vec<usize> = (0..st.cookies.len()).collect();
            idx.sort_by_key(|&i| (st.cookies[i].last_access, st.cookies[i].seq));
            let mut drop: Vec<usize> = idx[..st.cookies.len() - MAX_TOTAL].to_vec();
            drop.sort_unstable_by(|a, b| b.cmp(a));
            for i in drop {
                anywhere |= !st.cookies.remove(i).http_only;
            }
        }
        (here, anywhere)
    }

    /// Valor de la cabecera `Cookie` para una peticion, o `None` si no hay ninguna.
    pub fn cookie_header(&self, ctx: &CookieContext<'_>) -> Option<String> {
        self.cookie_header_until(ctx).0
    }

    /// Como [`Self::cookie_header`], con la hora Unix en que caduca la primera de ellas.
    pub fn cookie_header_until(&self, ctx: &CookieContext<'_>) -> (Option<String>, Option<i64>) {
        let list = self.matching(ctx);
        let until = list.iter().filter_map(|c| c.expires).min();
        let header = (!list.is_empty())
            .then(|| list.iter().map(|c| if c.name.is_empty() { c.value.clone() } else { format!("{}={}", c.name, c.value) }).collect::<Vec<_>>().join("; "));
        (header, until)
    }

    /// Cookies que se enviarian (seccion 5.8.3), ordenadas por ruta mas larga y antiguedad.
    /// Las particionadas solo salen en su particion; las demas, si no se bloquean.
    pub fn matching(&self, ctx: &CookieContext<'_>) -> Vec<Cookie> {
        if !matches!(ctx.url.scheme(), "http" | "https") || self.rule_for(ctx.url) == Some(SiteRule::Block) {
            return Vec::new();
        }
        let blocked = self.blocked(ctx);
        let partition = ctx.top_level_site.serialize();
        let mut refused = false;
        let Some(host) = canonical_host(ctx.url) else { return Vec::new() };
        let secure = is_secure_url(ctx.url);
        let path = ctx.url.path().to_string();
        let now = time::now();
        let mut st = self.lock();
        let before = st.cookies.len();
        st.cookies.retain(|c| c.expires.is_none_or(|e| e > now));
        if st.cookies.len() != before {
            st.dirty = true;
        }
        let mut out = Vec::new();
        for c in st.cookies.iter_mut() {
            let host_ok = if c.host_only { host == c.domain } else { domain_match(&host, &c.domain) };
            if !host_ok || !path_match(&path, &c.path) || (c.secure && !secure) || (c.http_only && !ctx.http_api) {
                continue;
            }
            let ss_ok = match ctx.same_site {
                SameSiteContext::SameSite => true,
                SameSiteContext::LaxNavigation => c.same_site != SameSite::Strict,
                SameSiteContext::CrossSite => c.same_site == SameSite::None,
            };
            if !ss_ok {
                continue;
            }
            match &c.partition {
                Some(p) if *p != partition || ctx.top_level_site.is_opaque() => continue,
                None if blocked => {
                    refused = true;
                    continue;
                }
                _ => {}
            }
            c.last_access = now;
            out.push(c.clone());
        }
        drop(st);
        if refused {
            self.note_blocked(ctx);
        }
        out.sort_by(|a, b| b.path.len().cmp(&a.path.len()).then(a.creation.cmp(&b.creation)).then(a.seq.cmp(&b.seq)));
        out
    }

    /// Todas las cookies (para la interfaz de ajustes).
    pub fn all(&self) -> Vec<Cookie> {
        self.lock().cookies.clone()
    }

    /// Borra todas las cookies.
    pub fn clear(&self) {
        let mut st = self.lock();
        st.cookies.clear();
        st.note(Gone::All);
        st.dirty = true;
        self.watchers.all_changed();
    }

    /// Borra las cookies cuyo dominio pertenece al sitio registrable de `host`, y las que
    /// otros sitios guardaron particionadas en el.
    pub fn clear_site(&self, host: &str) {
        self.clear_matching(&crate::ClearFilter::site(host));
    }

    /// Borra las cookies creadas en el intervalo del filtro y de su sitio (el suyo o el de su
    /// particion). Devuelve cuantas.
    pub fn clear_matching(&self, filter: &crate::ClearFilter) -> usize {
        let mut st = self.lock();
        st.note(Gone::Matching(filter.clone()));
        let before = st.cookies.len();
        st.cookies.retain(|c| {
            let site = filter.site_matches(&c.domain) || c.partition.as_deref().is_some_and(|p| filter.site_matches(site_host(p)));
            !(filter.time_matches(c.creation) && site)
        });
        let removed = before - st.cookies.len();
        if removed > 0 {
            st.dirty = true;
            self.watchers.all_changed();
        }
        removed
    }

    pub fn len(&self) -> usize {
        self.lock().cookies.len()
    }

    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }

    /// Serializa las cookies persistentes (y, con `set_keep_session`, las de sesion, con
    /// caducidad 0) si hubo cambios desde la ultima vez.
    pub(crate) fn take_dirty_snapshot(&self) -> Option<Vec<u8>> {
        let mut st = self.lock();
        if !st.dirty {
            return None;
        }
        st.dirty = false;
        let now = time::now();
        let mut out = String::new();
        let keep = self.keep_session.load(Ordering::Relaxed);
        let leaving = self.leaving();
        for c in st.cookies.iter().filter(|c| c.expires.map_or_else(|| keep && !leaving(c), |e| e > now)) {
            let ss = match c.same_site {
                SameSite::Strict => "s",
                SameSite::Lax => "l",
                SameSite::None => "n",
                SameSite::Default => "d",
            };
            out.push_str(&format!(
                "{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\t{}\n",
                crate::store::escape(&c.name),
                crate::store::escape(&c.value),
                c.domain,
                c.host_only as u8,
                crate::store::escape(&c.path),
                c.expires.unwrap_or(0),
                c.secure as u8,
                c.http_only as u8,
                ss,
                c.creation,
                c.last_access,
                c.partition.as_deref().map(crate::store::escape).unwrap_or_default()
            ));
        }
        Some(out.into_bytes())
    }

    pub(crate) fn mark_dirty(&self) {
        self.lock().dirty = true;
    }

    /// Carga lo guardado por `take_dirty_snapshot`. Las lineas invalidas se ignoran.
    pub(crate) fn load_snapshot(&self, data: &[u8]) {
        let text = String::from_utf8_lossy(data);
        let now = time::now();
        let keep = self.keep_session.load(Ordering::Relaxed);
        // Cookies de sesion guardadas que ya no se quieren: hay que reescribir el archivo.
        let mut unwanted = false;
        let mut st = self.lock();
        for line in text.lines().take(MAX_TOTAL) {
            let f: Vec<&str> = line.split('\t').collect();
            // La columna 12, la particion, falta en lo guardado por versiones anteriores.
            if f.len() != 11 && f.len() != 12 {
                continue;
            }
            let partition = f.get(11).map(|p| crate::store::unescape(p)).filter(|p| !p.is_empty() && p.len() <= MAX_ATTRIBUTE_VALUE);
            let num = |s: &str| s.parse::<i64>().ok();
            let (Some(exp), Some(creation), Some(last)) = (num(f[5]), num(f[9]), num(f[10])) else { continue };
            if exp != 0 && exp <= now {
                continue;
            }
            if exp == 0 && !keep {
                unwanted = true;
                continue;
            }
            let same_site = match f[8] {
                "s" => SameSite::Strict,
                "l" => SameSite::Lax,
                "n" => SameSite::None,
                _ => SameSite::Default,
            };
            let name = crate::store::unescape(f[0]);
            let value = crate::store::unescape(f[1]);
            if name.len() + value.len() > MAX_NAME_VALUE {
                continue;
            }
            st.seq += 1;
            let seq = st.seq;
            st.cookies.push(Cookie {
                name,
                value,
                domain: f[2].to_ascii_lowercase(),
                host_only: f[3] == "1",
                path: crate::store::unescape(f[4]),
                expires: (exp != 0).then(|| exp.min(now.saturating_add(MAX_AGE_SECS))),
                secure: f[6] == "1",
                http_only: f[7] == "1",
                same_site,
                creation,
                last_access: last,
                partition,
                seq,
            });
        }
        st.dirty = unwanted;
        self.watchers.all_changed();
    }
}

impl CookieJar {
    /// Lo que hay en `file` menos lo borrado, en un tarro aparte y sin las reglas del usuario.
    fn saved(file: &[u8], gone: &[Gone]) -> CookieJar {
        let jar = CookieJar::new(false);
        jar.set_keep_session(true);
        jar.load_snapshot(file);
        for g in gone {
            match g {
                Gone::All => jar.clear(),
                Gone::Matching(f) => {
                    jar.clear_matching(f);
                }
                Gone::One(k) => jar.lock().cookies.retain(|c| key(&c.name, &c.domain, c.host_only, &c.path, c.partition.as_deref()) != *k),
            }
        }
        jar
    }
}

impl Keep for CookieJar {
    fn gone(&self) -> Option<Vec<Gone>> {
        self.lock().held.clone()
    }

    fn hold(&self) {
        self.lock().held.get_or_insert_default();
    }

    fn note(&self, gone: Gone) {
        self.lock().note(gone);
    }

    fn fulfilled(&self) {
        if let Some(list) = &mut self.lock().held {
            list.clear();
        }
    }

    fn release(&self, file: Option<&[u8]>) {
        let keep = self.keep_session.load(Ordering::Relaxed);
        let goes = self.leaving();
        let mut st = self.lock();
        let gone = st.held.take().unwrap_or_default();
        for mut c in file.map(|f| CookieJar::saved(f, &gone).all()).unwrap_or_default() {
            let same = |d: &Cookie| d.name == c.name && d.domain == c.domain && d.host_only == c.host_only && d.path == c.path && d.partition == c.partition;
            if goes(&c) {
                // No debia haber pasado a esta sesion: tampoco si ya se habia cargado y sigue igual.
                st.cookies.retain(|d| !(same(d) && d.value == c.value && d.expires == c.expires));
                continue;
            }
            if (c.expires.is_none() && !keep) || st.cookies.iter().any(same) || st.cookies.len() >= MAX_TOTAL {
                continue;
            }
            st.seq += 1;
            c.seq = st.seq;
            st.cookies.push(c);
        }
        st.dirty = true;
        self.watchers.all_changed();
    }

    fn filtered(file: &[u8], gone: &[Gone]) -> Vec<u8> {
        let jar = CookieJar::saved(file, gone);
        jar.mark_dirty();
        jar.take_dirty_snapshot().unwrap_or_default()
    }

    fn load(&self, file: &[u8]) {
        self.load_snapshot(file);
    }

    fn snapshot(&self) -> Option<Vec<u8>> {
        self.take_dirty_snapshot()
    }

    fn unsaved(&self) {
        self.mark_dirty();
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn u(s: &str) -> Url {
        Url::parse(s).unwrap()
    }

    fn ctx<'a>(url: &'a Url, top: &'a Site) -> CookieContext<'a> {
        CookieContext { url, top_level_site: top, same_site: SameSiteContext::SameSite, http_api: true, storage_access: false }
    }

    fn set(jar: &CookieJar, url: &str, line: &str) -> bool {
        let url = u(url);
        let top = Site::from_url(&url);
        jar.store_response(&ctx(&url, &top), std::iter::once(line)) == 1
    }

    fn get(jar: &CookieJar, url: &str) -> Option<String> {
        let url = u(url);
        let top = Site::from_url(&url);
        jar.cookie_header(&ctx(&url, &top))
    }

    /// Quien se apunta se entera una vez del siguiente cambio de su sitio, y de lo que cambie
    /// para todos; quien no lee no vuelve a recibir avisos.
    #[test]
    fn a_watcher_hears_once_of_a_change_to_what_it_reads() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let jar = CookieJar::new(true);
        let heard = Arc::new(AtomicUsize::new(0));
        let watch = |jar: &CookieJar, who| {
            let heard = heard.clone();
            jar.watch(
                &u("https://www.example.com/a"),
                who,
                Box::new(move || {
                    heard.fetch_add(1, Ordering::Relaxed);
                }),
            );
        };
        let take = || heard.swap(0, Ordering::Relaxed);
        watch(&jar, 1);
        watch(&jar, 1);
        watch(&jar, 2);
        assert!(set(&jar, "https://other.org/", "a=1"));
        assert_eq!(take(), 0, "es de otro sitio");
        assert!(set(&jar, "https://sub.example.com/", "b=1; domain=example.com"));
        assert_eq!(take(), 2, "una vez cada uno");
        assert!(set(&jar, "https://www.example.com/", "c=1"));
        assert_eq!(take(), 0, "nadie ha vuelto a leer");
        type Change = fn(&CookieJar);
        let changes: [Change; 6] = [
            |j| j.clear(),
            |j| j.set_block_third_party(false),
            |j| j.set_site_rule("example.com", Some(SiteRule::Block)),
            |j| j.allow_third_party(&Site::from_url(&Url::parse("https://a.com/").unwrap()), true),
            |j| j.clear_storage_access(),
            |j| j.set_clear_by_default(true),
        ];
        for (i, change) in changes.iter().enumerate() {
            watch(&jar, 1);
            change(&jar);
            assert_eq!(take(), 1, "cambio {i}");
        }
        watch(&jar, 1);
        jar.unwatch(1);
        jar.clear();
        assert_eq!(take(), 0);
        // El de incognito hereda las reglas: tambien el aviso, pero no lo de las cookies.
        let private = CookieJar::new(true);
        private.inherit_site_rules(&jar);
        watch(&private, 3);
        jar.set_site_rule("example.com", None);
        assert_eq!(take(), 1, "regla heredada");
        watch(&private, 3);
        assert!(set(&jar, "https://example.com/", "d=1"));
        assert_eq!(take(), 0, "sus cookies son otras");
    }

    /// Lo que un script no ve no se avisa: una cookie `HttpOnly` cambia sin que el renderer se
    /// entere. Dejar de serlo, o pasar a serlo, si se nota. Y lo contestado dice hasta cuando vale.
    #[test]
    fn a_watcher_does_not_hear_of_cookies_scripts_cannot_see() {
        use std::sync::atomic::{AtomicUsize, Ordering};
        let jar = CookieJar::new(true);
        let heard = Arc::new(AtomicUsize::new(0));
        let url = u("https://www.example.com/");
        let watch = || {
            let heard = heard.clone();
            let tell = move || {
                heard.fetch_add(1, Ordering::Relaxed);
            };
            jar.watch(&url, 1, Box::new(tell));
        };
        let after = |line: &str| {
            watch();
            set(&jar, "https://www.example.com/", line);
            heard.swap(0, Ordering::Relaxed)
        };
        assert_eq!(after("s=1; HttpOnly"), 0);
        assert_eq!(after("s=2; HttpOnly"), 0);
        assert_eq!(after("s=; Max-Age=0; HttpOnly"), 0);
        assert_eq!(after("v=; Max-Age=0"), 0, "no habia nada que borrar");
        assert_eq!(after("v=1"), 1);
        assert_eq!(after("v=2; HttpOnly"), 1, "deja de verse");
        assert_eq!(after("v=3"), 1, "vuelve a verse");

        let top = Site::from_url(&url);
        let script = CookieContext { http_api: false, ..ctx(&url, &top) };
        let before = time::now();
        assert!(set(&jar, "https://www.example.com/", "t=1; Max-Age=60"));
        assert!(set(&jar, "https://www.example.com/", "u=1; Max-Age=30; HttpOnly"));
        let (header, until) = jar.cookie_header_until(&script);
        assert_eq!(header.as_deref(), Some("v=3; t=1"));
        assert!(until.is_some_and(|t| (before + 60..=time::now() + 60).contains(&t)), "{until:?}");
    }

    #[test]
    fn clear_by_time_and_site() {
        let jar = CookieJar::new(true);
        let now = time::now();
        let old = now - 7200;
        let exp = now + 86_400;
        let snap = format!(
            "a\t1\twww.example.com\t1\t/\t{exp}\t0\t0\tl\t{old}\t{old}\n\
             b\t1\tother.org\t1\t/\t{exp}\t0\t0\tl\t{old}\t{old}\n"
        );
        jar.load_snapshot(snap.as_bytes());
        assert!(set(&jar, "https://example.com/", "c=1"));
        assert!(set(&jar, "https://other.org/", "d=1"));
        assert_eq!(jar.len(), 4);
        // Ultima hora de example.com: solo la recien creada.
        let f = crate::ClearFilter::since(now - 3600).with_site("sub.example.com");
        assert_eq!(jar.clear_matching(&f), 1);
        assert_eq!(get(&jar, "https://www.example.com/").as_deref(), Some("a=1"));
        // Ultima hora de todos los sitios.
        assert_eq!(jar.clear_matching(&crate::ClearFilter::since(now - 3600)), 1);
        assert_eq!(get(&jar, "https://other.org/").as_deref(), Some("b=1"));
        // Todo lo de other.org.
        assert_eq!(jar.clear_matching(&crate::ClearFilter::site("other.org")), 1);
        assert_eq!(jar.len(), 1);
        assert!(jar.take_dirty_snapshot().is_some());
    }

    #[test]
    fn basic_set_and_get() {
        let jar = CookieJar::new(true);
        assert!(set(&jar, "https://www.example.com/a/b", "id=1"));
        assert!(set(&jar, "https://www.example.com/", "x=2; Path=/; Domain=example.com"));
        assert_eq!(get(&jar, "https://www.example.com/a/c").as_deref(), Some("id=1; x=2"));
        assert_eq!(get(&jar, "https://www.example.com/").as_deref(), Some("x=2"));
        assert_eq!(get(&jar, "https://sub.example.com/").as_deref(), Some("x=2"));
        assert_eq!(get(&jar, "https://other.com/"), None);
    }

    #[test]
    fn public_suffix_and_foreign_domains_rejected() {
        let jar = CookieJar::new(true);
        assert!(!set(&jar, "https://www.example.com/", "a=1; Domain=com"));
        assert!(!set(&jar, "https://foo.github.io/", "a=1; Domain=github.io"));
        assert!(!set(&jar, "https://www.example.com/", "a=1; Domain=other.com"));
        // Dominio igual al sufijo publico que es el propio host: cookie de host.
        assert!(set(&jar, "https://github.io/", "a=1; Domain=github.io"));
        assert!(jar.all()[0].host_only);
    }

    #[test]
    fn secure_and_prefixes() {
        let jar = CookieJar::new(true);
        assert!(!set(&jar, "http://example.com/", "a=1; Secure"));
        assert!(!set(&jar, "https://example.com/", "__Secure-a=1"));
        assert!(set(&jar, "https://example.com/", "__Secure-a=1; Secure"));
        assert!(!set(&jar, "https://example.com/", "__Host-b=1; Secure; Path=/; Domain=example.com"));
        assert!(!set(&jar, "https://example.com/x/", "__Host-b=1; Secure"));
        assert!(set(&jar, "https://example.com/", "__Host-b=1; Secure; Path=/"));
        assert!(!set(&jar, "https://example.com/", "__host-c=1"));
        assert!(!set(&jar, "https://example.com/", "=__Host-x"));
        // Una cookie no segura no pisa una segura.
        assert!(set(&jar, "https://example.com/", "s=1; Secure"));
        assert!(!set(&jar, "http://example.com/", "s=2"));
        assert_eq!(get(&jar, "http://example.com/"), None);
    }

    #[test]
    fn http_only_and_script() {
        let jar = CookieJar::new(true);
        assert!(set(&jar, "https://example.com/", "h=1; HttpOnly"));
        let url = u("https://example.com/");
        let top = Site::from_url(&url);
        assert!(!jar.set_from_script(&ctx(&url, &top), "h=2"));
        assert!(!jar.set_from_script(&ctx(&url, &top), "j=2; HttpOnly"));
        assert!(jar.set_from_script(&ctx(&url, &top), "j=2"));
        let script = CookieContext { http_api: false, ..ctx(&url, &top) };
        assert_eq!(jar.cookie_header(&script).as_deref(), Some("j=2"));
    }

    #[test]
    fn samesite_rules() {
        let jar = CookieJar::new(true);
        assert!(set(&jar, "https://a.com/", "strict=1; SameSite=Strict"));
        assert!(set(&jar, "https://a.com/", "lax=1; SameSite=Lax"));
        assert!(set(&jar, "https://a.com/", "def=1"));
        assert!(set(&jar, "https://a.com/", "none=1; SameSite=None; Secure"));
        assert!(!set(&jar, "https://a.com/", "bad=1; SameSite=None"));
        let url = u("https://a.com/");
        let top = Site::from_url(&url);
        let nav = CookieContext { same_site: SameSiteContext::LaxNavigation, ..ctx(&url, &top) };
        assert_eq!(jar.cookie_header(&nav).as_deref(), Some("lax=1; def=1; none=1"));
        let cross = CookieContext { same_site: SameSiteContext::CrossSite, ..ctx(&url, &top) };
        assert_eq!(jar.cookie_header(&cross).as_deref(), Some("none=1"));
    }

    #[test]
    fn a_site_rule_covers_the_domain_and_its_subdomains() {
        let jar = CookieJar::new(true);
        let url = Url::parse("https://www.example.com/").unwrap();
        let top = Site::from_url(&url);
        let ctx = CookieContext { url: &url, top_level_site: &top, same_site: SameSiteContext::SameSite, http_api: true, storage_access: false };
        assert_eq!(jar.store_response(&ctx, ["a=1"].into_iter()), 1);
        jar.set_site_rule("example.com", Some(SiteRule::Block));
        // Ni se envian ni se guardan; lo que habia sigue ahi.
        assert_eq!(jar.cookie_header(&ctx), None);
        assert_eq!(jar.store_response(&ctx, ["b=1"].into_iter()), 0);
        assert!(!jar.set_from_script(&ctx, "c=1"));
        assert_eq!(jar.all().len(), 1);
        // La regla del dominio mas concreto pesa mas.
        jar.set_site_rule("www.example.com", Some(SiteRule::Allow));
        assert_eq!(jar.cookie_header(&ctx).as_deref(), Some("a=1"));
        assert_eq!(jar.site_rule("example.com"), Some(SiteRule::Block));
        assert_eq!(jar.site_rule("notexample.com"), None);
        jar.set_site_rule("www.example.com", None);
        jar.set_site_rule("example.com", None);
        assert_eq!(jar.cookie_header(&ctx).as_deref(), Some("a=1"));
    }

    #[test]
    fn a_trailing_dot_or_capitals_do_not_escape_a_rule() {
        let jar = CookieJar::new(true);
        jar.set_site_rule("Example.COM.", Some(SiteRule::Block));
        assert_eq!(jar.site_rules(), [("example.com".to_string(), SiteRule::Block)]);
        let url = Url::parse("https://www.example.com./").unwrap();
        let top = Site::from_url(&url);
        let ctx = CookieContext { url: &url, top_level_site: &top, same_site: SameSiteContext::SameSite, http_api: true, storage_access: false };
        assert_eq!(jar.store_response(&ctx, ["a=1"].into_iter()), 0);
        assert_eq!(jar.site_rule("example.com."), Some(SiteRule::Block));
        assert_eq!(rule_host("https://Example.com./x").as_deref(), Some("example.com"));
        jar.set_site_rule("example.com.", None);
        assert_eq!(jar.site_rules(), []);
    }

    #[test]
    fn an_allow_rule_lets_the_site_use_its_cookies_as_a_third_party() {
        let jar = CookieJar::new(true);
        let url = Url::parse("https://widget.example/").unwrap();
        let own = Site::from_url(&url);
        let top = Site::from_url(&Url::parse("https://blog.example/").unwrap());
        let ctx = |top_level_site| CookieContext { url: &url, top_level_site, same_site: SameSiteContext::CrossSite, http_api: true, storage_access: false };
        let first = CookieContext { same_site: SameSiteContext::SameSite, ..ctx(&own) };
        assert_eq!(jar.store_response(&first, ["s=1; SameSite=None; Secure"].into_iter()), 1);
        assert_eq!(jar.cookie_header(&ctx(&top)), None);
        jar.set_site_rule("widget.example", Some(SiteRule::Allow));
        assert_eq!(jar.cookie_header(&ctx(&top)).as_deref(), Some("s=1"));
        jar.set_site_rule("widget.example", None);
        jar.set_block_third_party(false);
        assert_eq!(jar.cookie_header(&ctx(&top)).as_deref(), Some("s=1"));
    }

    #[test]
    fn what_is_cleared_on_exit_follows_the_rules_like_chrome() {
        let jar = CookieJar::new(true);
        let cookie = |url: &str, line: &str, top: Option<&str>| {
            let url = Url::parse(url).unwrap();
            let site = Site::from_url(&top.map_or_else(|| url.clone(), |t| Url::parse(t).unwrap()));
            let same = if top.is_some() { SameSiteContext::CrossSite } else { SameSiteContext::SameSite };
            let ctx = CookieContext { url: &url, top_level_site: &site, same_site: same, http_api: true, storage_access: false };
            assert_eq!(jar.store_response(&ctx, [line].into_iter()), 1, "{line}");
        };
        let fill = || {
            cookie("https://a.example/", "s=1", None);
            cookie("https://a.example/", "p=1; Max-Age=600", None);
            cookie("https://sub.a.example/", "h=1", None);
            cookie("https://mail.b.example/", "d=1; Domain=b.example", None);
            cookie("https://c.example/", "c=1", None);
            cookie("https://w.example/", "part=1; Secure; SameSite=None; Partitioned", Some("https://a.example/"));
        };
        let left = || {
            let mut v: Vec<String> = jar.all().iter().map(|c| c.name.clone()).collect();
            v.sort();
            v.join(",")
        };
        fill();
        assert_eq!(jar.clear_on_exit(), 0, "sin reglas ni ajuste no se borra nada");

        // La regla vale para el host y sus subdominios; las de sesion y las persistentes, y la
        // particionada bajo ese sitio.
        jar.set_site_rule("a.example", Some(SiteRule::ClearOnExit));
        assert_eq!(jar.clear_on_exit(), 4);
        assert_eq!(left(), "c,d");

        // Regla en un subdominio: no toca el dominio de registro.
        fill();
        jar.set_site_rule("a.example", None);
        jar.set_site_rule("sub.a.example", Some(SiteRule::ClearOnExit));
        assert_eq!(jar.clear_on_exit(), 1);
        assert_eq!(left(), "c,d,p,part,s");
        jar.set_site_rule("sub.a.example", None);

        // Con el ajuste general se borra todo menos lo permitido (y lo bloqueado, que se queda).
        // Permitir un subdominio conserva la cookie de dominio que recibe.
        fill();
        jar.set_clear_by_default(true);
        jar.set_site_rule("mail.b.example", Some(SiteRule::Allow));
        jar.set_site_rule("c.example", Some(SiteRule::Block));
        jar.clear_on_exit();
        assert_eq!(left(), "c,d");
        assert!(jar.clears_on_exit("a.example") && !jar.clears_on_exit("mail.b.example") && !jar.clears_on_exit("x.mail.b.example"));
    }

    #[test]
    fn a_clear_on_exit_rule_allows_the_site_as_a_third_party() {
        let jar = CookieJar::new(true);
        let url = Url::parse("https://widget.example/").unwrap();
        let top = Site::from_url(&Url::parse("https://blog.example/").unwrap());
        let ctx = CookieContext { url: &url, top_level_site: &top, same_site: SameSiteContext::CrossSite, http_api: true, storage_access: false };
        jar.set_clear_by_default(true);
        assert!(jar.blocks(&ctx), "el ajuste general no es una excepcion");
        jar.set_site_rule("widget.example", Some(SiteRule::ClearOnExit));
        assert!(!jar.blocks(&ctx));
    }

    #[test]
    fn incognito_inherits_rules_and_keeps_its_own() {
        let normal = CookieJar::new(true);
        let incognito = CookieJar::new(true);
        incognito.inherit_site_rules(&normal);
        normal.set_site_rule("a.example", Some(SiteRule::Block));
        assert_eq!(incognito.site_rule("a.example"), Some(SiteRule::Block));
        incognito.set_site_rule("a.example", Some(SiteRule::Allow));
        incognito.set_site_rule("b.example", Some(SiteRule::Block));
        assert_eq!((incognito.site_rule("a.example"), incognito.site_rule("b.example")), (Some(SiteRule::Allow), Some(SiteRule::Block)));
        assert_eq!(normal.site_rules(), vec![("a.example".to_string(), SiteRule::Block)]);
        assert_eq!(rule_host(" [*.]Example.COM "), Some("example.com".to_string()));
        assert_eq!(rule_host("https://www.example.com/x?y"), Some("www.example.com".to_string()));
        assert_eq!(rule_host("no es un sitio"), None);
    }

    #[test]
    fn third_party_blocked() {
        let jar = CookieJar::new(true);
        assert!(set(&jar, "https://tracker.com/", "t=1; SameSite=None; Secure"));
        let url = u("https://tracker.com/pixel");
        let top = Site::from_url(&u("https://news.com/"));
        let c = CookieContext { same_site: SameSiteContext::CrossSite, ..ctx(&url, &top) };
        assert_eq!(jar.cookie_header(&c), None);
        assert_eq!(jar.store_response(&c, std::iter::once("t2=1; SameSite=None; Secure")), 0);
        let open = CookieJar::new(false);
        assert_eq!(open.store_response(&c, std::iter::once("t2=1; SameSite=None; Secure")), 1);
        // Excepcion del usuario para un sitio de nivel superior: solo vale en sus paginas, y
        // solo deja pasar las cookies que el propio sitio marco para uso entre sitios.
        assert!(set(&jar, "https://tracker.com/", "lax=1"));
        jar.allow_third_party(&top, true);
        assert!(jar.third_party_allowed(&top) && !jar.blocks(&c));
        assert_eq!(jar.cookie_header(&c).as_deref(), Some("t=1"));
        assert_eq!(jar.store_response(&c, std::iter::once("t2=1; SameSite=None; Secure")), 1);
        let other = Site::from_url(&u("https://shop.com/"));
        assert_eq!(jar.cookie_header(&CookieContext { same_site: SameSiteContext::CrossSite, ..ctx(&url, &other) }), None);
        jar.allow_third_party(&top, false);
        assert_eq!(jar.cookie_header(&c), None);
    }

    fn cross<'a>(url: &'a Url, top: &'a Site) -> CookieContext<'a> {
        CookieContext { same_site: SameSiteContext::CrossSite, ..ctx(url, top) }
    }

    #[test]
    fn partitioned_cookies_live_in_their_top_level_site() {
        let jar = CookieJar::new(true);
        let url = u("https://widget.com/w");
        let (news, shop) = (Site::from_url(&u("https://news.com/")), Site::from_url(&u("https://shop.com/")));
        // De tercero: la particionada entra aunque se bloqueen las demas; sin Secure, no.
        let lines = ["p=1; Secure; SameSite=None; Partitioned; Path=/; Max-Age=999", "u=1; Secure; SameSite=None", "q=1; SameSite=None; Partitioned"];
        assert_eq!(jar.store_response(&cross(&url, &news), lines.into_iter()), 1);
        assert_eq!(jar.all()[0].partition.as_deref(), Some("https://news.com"));
        assert_eq!(jar.cookie_header(&cross(&url, &news)).as_deref(), Some("p=1"));
        // En otro sitio de nivel superior no existe, ni como primera parte.
        assert_eq!(jar.cookie_header(&cross(&url, &shop)), None);
        assert_eq!(get(&jar, "https://widget.com/"), None);
        // La misma cookie en otra particion es otra cookie.
        assert_eq!(jar.store_response(&cross(&url, &shop), std::iter::once("p=2; Secure; SameSite=None; Partitioned; Path=/; Max-Age=999")), 1);
        assert_eq!(jar.cookie_header(&cross(&url, &news)).as_deref(), Some("p=1"));
        assert_eq!(jar.cookie_header(&cross(&url, &shop)).as_deref(), Some("p=2"));
        // `document.cookie` de un marco bloqueado: solo particionadas.
        assert!(!jar.set_from_script(&cross(&url, &news), "s=1; Secure; SameSite=None"));
        assert!(jar.set_from_script(&cross(&url, &news), "s=2; Secure; SameSite=None; Partitioned; Max-Age=999"));
        assert_eq!(jar.cookie_header(&cross(&url, &news)).as_deref(), Some("p=1; s=2"));
        // Persisten con su particion; lo guardado sin la columna nueva se sigue leyendo.
        let snap = jar.take_dirty_snapshot().unwrap();
        let j2 = CookieJar::new(true);
        j2.load_snapshot(&snap);
        j2.load_snapshot(b"old\t1\twidget.com\t1\t/\t9999999999\t1\t0\tn\t1\t1\n");
        assert_eq!(j2.len(), 4);
        assert_eq!(j2.cookie_header(&cross(&url, &shop)).as_deref(), Some("p=2"));
        // Borrar los datos de news.com se lleva lo particionado alli.
        j2.clear_site("news.com");
        assert_eq!(j2.cookie_header(&cross(&url, &news)), None);
        assert_eq!(j2.len(), 2);
    }

    #[test]
    fn partition_byte_limit() {
        let jar = CookieJar::new(true);
        let url = u("https://widget.com/");
        let top = Site::from_url(&u("https://news.com/"));
        let big = "v".repeat(3000);
        for i in 0..5 {
            assert!(jar.set_from_script(&cross(&url, &top), &format!("c{i}={big}; Secure; SameSite=None; Partitioned")));
        }
        let total: usize = jar.all().iter().map(|c| c.name.len() + c.value.len()).sum();
        assert!(total <= MAX_PARTITION_BYTES && jar.len() == 3, "{total} {}", jar.len());
        // Las mas recientes quedan.
        assert!(jar.all().iter().any(|c| c.name == "c4"));
    }

    #[test]
    fn storage_access_and_blocked_log() {
        let jar = CookieJar::new(true);
        assert!(set(&jar, "https://login.com/", "sid=1; Secure; SameSite=None"));
        assert!(set(&jar, "https://login.com/", "lax=1"));
        let url = u("https://login.com/me");
        let top = Site::from_url(&u("https://blog.com/"));
        let embedded = Site::from_url(&url);
        assert_eq!(jar.cookie_header(&cross(&url, &top)), None);
        // El intento queda anotado para el indicador, una sola vez por sitio.
        assert_eq!(jar.cookie_header(&cross(&url, &top)), None);
        assert_eq!(jar.blocked_third_parties(&top), vec!["https://login.com".to_string()]);
        // Un tercero sin cookies no se anota.
        let other = u("https://cdn.net/x.js");
        assert_eq!(jar.cookie_header(&cross(&other, &top)), None);
        assert_eq!(jar.blocked_third_parties(&top).len(), 1);
        // Con acceso concedido al documento: solo las de uso entre sitios.
        let granted = CookieContext { storage_access: true, ..cross(&url, &top) };
        assert_eq!(jar.cookie_header(&granted).as_deref(), Some("sid=1"));
        assert!(jar.set_from_script(&granted, "n=1; Secure; SameSite=None"));
        assert!(!jar.set_from_script(&granted, "l=1"));
        // Las decisiones se recuerdan por par, se listan y se olvidan.
        assert_eq!(jar.storage_access(&embedded, &top), None);
        jar.set_storage_access(&embedded, &top, Some(true));
        jar.set_storage_access(&Site::from_url(&other), &top, Some(false));
        assert_eq!(jar.storage_access(&embedded, &top), Some(true));
        assert_eq!(jar.storage_access(&top, &embedded), None);
        assert_eq!(jar.storage_access_decisions().len(), 2);
        jar.set_storage_access(&embedded, &top, None);
        assert_eq!(jar.storage_access(&embedded, &top), None);
        jar.clear_storage_access();
        assert!(jar.storage_access_decisions().is_empty());
        // La excepcion del sitio borra su anotacion y se lista.
        jar.allow_third_party(&top, true);
        assert!(jar.blocked_third_parties(&top).is_empty());
        assert_eq!(jar.third_party_exceptions(), vec!["https://blog.com".to_string()]);
        jar.clear_third_party_exceptions();
        assert!(!jar.third_party_allowed(&top));
    }

    #[test]
    fn expiry_and_limits() {
        let jar = CookieJar::new(true);
        assert!(set(&jar, "https://a.com/", "x=1; Max-Age=100"));
        assert!(set(&jar, "https://a.com/", "x=1; Max-Age=0"));
        assert_eq!(get(&jar, "https://a.com/"), None);
        assert!(set(&jar, "https://a.com/", "y=1; Expires=Wed, 21 Oct 2099 07:28:00 GMT"));
        let c = &jar.all()[0];
        assert!(c.expires.unwrap() <= time::now() + MAX_AGE_SECS);
        for i in 0..(MAX_PER_SITE + 20) {
            assert!(set(&jar, "https://a.com/", &format!("c{i}=v")));
        }
        assert_eq!(jar.len(), MAX_PER_SITE);
        let big = format!("n={}", "v".repeat(MAX_NAME_VALUE));
        assert!(!set(&jar, "https://a.com/", &big));
        assert!(!set(&jar, "https://a.com/", "a=b\x01c"));
    }

    #[test]
    fn path_rules() {
        assert!(path_match("/a/b", "/a"));
        assert!(path_match("/a/b", "/a/"));
        assert!(!path_match("/ab", "/a"));
        assert_eq!(default_path(&u("https://a.com/x/y/z")), "/x/y");
        assert_eq!(default_path(&u("https://a.com/x")), "/");
        assert!(domain_match("a.b.com", "b.com"));
        assert!(!domain_match("ab.com", "b.com"));
    }

    #[test]
    fn session_cookies_are_saved_only_when_asked_and_never_for_sites_cleared_on_exit() {
        let jar = CookieJar::new(true);
        jar.set_keep_session(true);
        jar.set_site_rule("b.com", Some(SiteRule::ClearOnExit));
        assert!(set(&jar, "https://a.com/", "s=1"));
        assert!(set(&jar, "https://b.com/", "s=2"));
        let snap = jar.take_dirty_snapshot().unwrap();
        let text = String::from_utf8_lossy(&snap).into_owned();
        assert!(text.contains("a.com") && !text.contains("b.com"));
        let kept = CookieJar::new(true);
        kept.set_keep_session(true);
        kept.load_snapshot(&snap);
        assert_eq!(get(&kept, "https://a.com/").as_deref(), Some("s=1"));
        // Sigue siendo de sesion, y no hay nada que reescribir.
        assert_eq!(kept.all()[0].expires, None);
        assert!(kept.take_dirty_snapshot().is_none());
        // Sin «continuar» no se cargan, y el archivo se rehace sin ellas.
        let gone = CookieJar::new(true);
        gone.load_snapshot(&snap);
        assert_eq!(gone.len(), 0);
        assert_eq!(gone.take_dirty_snapshot().as_deref(), Some(&[][..]));
        // Al cambiar una regla dejan de guardarse las de ese sitio, y todas al apagarlo.
        jar.set_site_rule("a.com", Some(SiteRule::ClearOnExit));
        assert_eq!(jar.take_dirty_snapshot().as_deref(), Some(&[][..]));
        jar.set_site_rule("a.com", None);
        assert!(!jar.take_dirty_snapshot().unwrap().is_empty());
        jar.set_keep_session(false);
        assert_eq!(jar.take_dirty_snapshot().as_deref(), Some(&[][..]));
    }

    #[test]
    fn snapshot_roundtrip() {
        let jar = CookieJar::new(true);
        assert!(set(&jar, "https://a.com/", "p=1\tq; Max-Age=1000; HttpOnly"));
        assert!(set(&jar, "https://a.com/", "session=1"));
        let snap = jar.take_dirty_snapshot().unwrap();
        assert!(jar.take_dirty_snapshot().is_none());
        let j2 = CookieJar::new(true);
        j2.load_snapshot(&snap);
        assert_eq!(j2.len(), 1);
        assert!(j2.all()[0].http_only);
    }
}
