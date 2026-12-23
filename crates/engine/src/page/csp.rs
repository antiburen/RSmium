//! CSP de lo que pide el motor, tambien sin scripts: imagenes (`img-src`), hojas de estilo
//! externas (`style-src-elem`) y fuentes (`font-src`), cuando las pide y cuando las adelanta el
//! escaner. Lo negado no sale; lo permitido lleva sus listas para que el navegador compruebe cada
//! redireccion. Y el estilo en linea: `<style>` (`style-src-elem`, con nonces y hashes) y
//! atributos `style` (`style-src-attr`) del parser y de `setAttribute`; los que pone el CSSOM
//! (`el.style`) no los rige. Las de solo aviso avisan y nunca bloquean.

use super::{Doc, Fetch};
use crate::host::{ConsoleLevel, Destination, FetchRequest, HashAlg, Host};
use rsm_dom::NodeId;
use rsm_url::Url;
use rsm_webapi::{CspDisposition, CspPolicy};

/// La directiva de un recurso que pide el motor (`None`: no es suyo juzgarlo aqui). Los scripts
/// los juzga la ventana; los `<use>` externos son siempre del propio origen.
/// Una precarga (`<link rel=preload as=...>`) se juzga por el destino de su `as`; sin destino
/// (`dest` `None`: un aviso de redireccion sin la peticion) no se juzga aqui, y el navegador la
/// sigue cortando con las listas con las que salio.
fn directive(what: &Fetch, dest: Option<Destination>) -> Option<(&'static str, &'static [&'static str])> {
    match what {
        Fetch::Image(_) | Fetch::Icon => Some(("img-src", rsm_webapi::CSP_IMG)),
        Fetch::Sheet(_) => Some(("style-src-elem", rsm_webapi::CSP_STYLE)),
        Fetch::Font(_) => Some(("font-src", rsm_webapi::CSP_FONT)),
        Fetch::Preload(..) => match dest? {
            Destination::Script => Some(("script-src-elem", rsm_webapi::CSP_SCRIPT)),
            Destination::Style => Some(("style-src-elem", rsm_webapi::CSP_STYLE)),
            Destination::Image => Some(("img-src", rsm_webapi::CSP_IMG)),
            Destination::Font => Some(("font-src", rsm_webapi::CSP_FONT)),
            Destination::Media => Some(("media-src", rsm_webapi::CSP_MEDIA)),
            Destination::Worker => Some(("worker-src", rsm_webapi::CSP_WORKER)),
            Destination::Empty => Some(("connect-src", rsm_webapi::CSP_CONNECT)),
        },
        // La del documento en blanco ya la juzgo la ventana con las suyas.
        Fetch::Script(..) | Fetch::Sprite(_) | Fetch::Blank(..) => None,
    }
}

/// Listas que caben en una peticion (ver `rsm_webapi::csp_enforced_lists`) de las politicas que
/// bloquean de `policies`, para `names` con `nonce`.
fn lists(policies: &[CspPolicy], names: &[&str], nonce: &str) -> Vec<Vec<String>> {
    rsm_webapi::csp_enforced_lists(policies, |p| p.url_list(names, nonce))
}

impl Doc {
    /// El `nonce` del elemento de una hoja de estilo (vacio en lo demas).
    fn nonce_of(&self, what: &Fetch) -> String {
        match what {
            Fetch::Sheet(id) => self.loading.get(id).map(|l| l.nonce.clone()).unwrap_or_default(),
            _ => String::new(),
        }
    }

    /// Comprueba `url` con la directiva efectiva `names` (p. ej. `["img-src", "default-src"]`) de
    /// las politicas del documento, tambien sin scripts, y avisa de cada una que lo niega (con
    /// scripts, `securitypolicyviolation`; sin ellos, la consola). Las de solo aviso no bloquean.
    /// `nonce`: el del elemento, si lo tiene (hojas de estilo).
    pub(crate) fn csp_allows(&mut self, host: &mut dyn Host, directive: &'static str, names: &[&str], url: &Url, nonce: &str) -> bool {
        if self.csp_policies.is_empty() {
            return true;
        }
        let doc = self.url.clone();
        self.judge(host, directive, url.as_str(), |p, _| p.allows_nonced(names, url, &doc, nonce))
    }

    /// Comprueba `ok` con cada politica y avisa de las que lo niegan (`blocked`: lo negado, una
    /// URL o `inline`). `false` si alguna que bloquea lo niega.
    fn judge(&mut self, host: &mut dyn Host, directive: &'static str, blocked: &str, mut ok: impl FnMut(&CspPolicy, &mut dyn Host) -> bool) -> bool {
        let (allowed, notices) = {
            let verdict = rsm_webapi::csp_evaluate(&self.csp_policies, |p| ok(p, &mut *host));
            let notices: Vec<(String, bool)> = verdict.violated.iter().map(|p| (p.text().to_string(), p.disposition() == CspDisposition::Report)).collect();
            (verdict.allowed, notices)
        };
        for (original, report_only) in notices {
            if self.dom.scripted() {
                self.js(|w| w.report_csp(directive, blocked, &original, report_only));
            } else {
                host.console(ConsoleLevel::Error, &rsm_webapi::csp_violation_message(directive, blocked, report_only), "", 0);
            }
        }
        allowed
    }

    /// Un `<style>` (`attr` falso, con su `nonce`) o un atributo `style` con `text` cumple la CSP;
    /// avisa de lo que no.
    pub(super) fn inline_style_allowed(&mut self, host: &mut dyn Host, attr: bool, nonce: &str, text: &str) -> bool {
        if self.csp_policies.is_empty() {
            return true;
        }
        let directive = if attr { "style-src-attr" } else { "style-src-elem" };
        self.judge(host, directive, "inline", |p, h| {
            let mut digest = |a: rsm_webapi::DigestAlgorithm, data: &[u8]| {
                let alg = match a {
                    rsm_webapi::DigestAlgorithm::Sha256 => HashAlg::Sha256,
                    rsm_webapi::DigestAlgorithm::Sha384 => HashAlg::Sha384,
                    rsm_webapi::DigestAlgorithm::Sha512 => HashAlg::Sha512,
                    _ => return None,
                };
                h.digest(alg, data)
            };
            p.allows_inline_style(attr, nonce, text, &mut digest)
        })
    }

    /// Juzga el atributo `style` actual de `n` y lo admite o no en el estilo. Con la CSP
    /// restringiendolos, el estilo solo aplica lo admitido: lo que no llega a juzgarse (colas
    /// llenas) no se aplica. Lo que puso el CSSOM ya esta admitido y no se vuelve a juzgar.
    pub(super) fn check_style_attr(&mut self, host: &mut dyn Host, n: NodeId) {
        if !self.csp_policies.iter().any(|p| p.effective(rsm_webapi::CSP_STYLE_ATTR).is_some()) {
            return;
        }
        let text = self.dom.doc().element(n).and_then(|e| e.attr("style")).unwrap_or("").to_string();
        if text.trim().is_empty() || (self.view.styles.style_gate_len().is_some() && self.view.styles.style_attr_admitted(n, &text)) {
            return;
        }
        let ok = self.inline_style_allowed(host, true, "", &text);
        self.view.styles.admit_style_attr(n, ok.then_some(text.as_str()));
    }

    /// Elementos cuyo atributo `style` cambio un script (ver `Queue::style_attrs`).
    pub(crate) fn style_attrs(&mut self, host: &mut dyn Host, changed: Vec<NodeId>) {
        for n in changed {
            if self.dom.doc().get(n).is_some() {
                self.check_style_attr(host, n);
            }
        }
    }

    /// Juzga los `<style>` de los arboles de sombra que la vista no pudo decidir sola (con hashes
    /// y avisos), y le pide que los vuelva a reunir.
    pub(crate) fn judge_shadow_styles(&mut self, host: &mut dyn Host) {
        let pending = std::mem::take(&mut self.view.shadow_pending);
        if pending.is_empty() {
            return;
        }
        for (key, nonce, text) in pending {
            let ok = self.inline_style_allowed(host, false, &nonce, &text);
            self.view.style_verdicts.insert(key, ok);
        }
        self.view.shadow_changed();
        host.request_frame();
    }

    /// `media-src` de un reproductor para `url`: las listas con las que se abre (vacias sin
    /// ninguna), o `None` si lo niega (ya avisado).
    pub(crate) fn media_csp(&mut self, host: &mut dyn Host, url: &str) -> Option<Vec<Vec<String>>> {
        let Ok(u) = Url::parse(url) else { return Some(Vec::new()) };
        if !self.csp_allows(host, "media-src", rsm_webapi::CSP_MEDIA, &u, "") {
            return None;
        }
        Some(lists(&self.csp_policies, rsm_webapi::CSP_MEDIA, ""))
    }

    /// Politicas de `<meta>` puestos por scripts: rigen lo que se pida desde ahora.
    pub(crate) fn add_meta_csp(&mut self, host: &mut dyn Host, headers: &[String]) {
        for h in headers {
            host.meta_policy(h);
        }
        for p in headers.iter().flat_map(|h| CspPolicy::parse_list(h)) {
            if !self.csp_policies.iter().any(|q| q.text() == p.text() && q.disposition() == p.disposition()) {
                self.csp_policies.push(p);
            }
        }
        self.sync_style_csp();
    }

    /// Pasa a la vista las politicas que restringen los `<style>` (para los que instala sola), y
    /// activa el filtro de los atributos `style` si alguna que bloquea los restringe (los que ya
    /// habia quedan admitidos: la politica rige lo que viene despues).
    pub(super) fn sync_style_csp(&mut self) {
        let restricts = |p: &&CspPolicy| p.effective(rsm_webapi::CSP_STYLE).is_some();
        self.view.style_csp = self.csp_policies.iter().filter(restricts).cloned().collect();
        // Los veredictos de los `<style>` en sombra eran de las politicas de antes.
        self.view.style_verdicts.clear();
        let gate = self.csp_policies.iter().any(|p| p.disposition() == CspDisposition::Enforce && p.effective(rsm_webapi::CSP_STYLE_ATTR).is_some());
        let doc = self.dom.doc();
        let existing = doc.descendants(doc.root()).filter_map(|n| Some((n, doc.element(n)?.attr("style")?)));
        self.view.styles.set_style_gate(gate, existing);
    }

    /// CSP de un recurso que pide el motor: `Err` si lo niega (ya avisado); si no, las listas con
    /// las que sale, para sus redirecciones (`None` sin ninguna).
    pub(super) fn resource_csp(&mut self, host: &mut dyn Host, req: &FetchRequest, what: &Fetch) -> Result<Option<Vec<Vec<String>>>, ()> {
        let Some((directive, names)) = directive(what, Some(req.destination)) else { return Ok(None) };
        let Ok(url) = Url::parse(&req.url) else { return Ok(None) };
        if self.csp_policies.is_empty() {
            return Ok(None);
        }
        let nonce = self.nonce_of(what);
        if !self.csp_allows(host, directive, names, &url, &nonce) {
            return Err(());
        }
        let lists = lists(&self.csp_policies, names, &nonce);
        Ok((!lists.is_empty()).then_some(lists))
    }

    /// El navegador nego una redireccion de la peticion `id` a `blocked` (un origen): se avisa
    /// con las politicas que lo niegan, como si se hubiera pedido alli.
    pub(super) fn redirect_blocked(&mut self, host: &mut dyn Host, what: &Fetch, blocked: &str) {
        let (Some((directive, names)), Ok(url)) = (directive(what, None), Url::parse(blocked)) else { return };
        let nonce = self.nonce_of(what);
        self.csp_allows(host, directive, names, &url, &nonce);
    }

    /// `base-uri` para un `<base>` que vio el escaner, sin avisar (lo hara el parser).
    pub(super) fn preload_base_allowed(&self, url: &Url) -> bool {
        let ahead = self.csp_policies.iter().chain(&self.scan_csp).filter(|p| p.disposition() == CspDisposition::Enforce);
        ahead.into_iter().all(|p| p.allows_nonced(super::BASE_URI, url, &self.url, ""))
    }

    /// Las listas con las que sale lo que adelanta el escaner (las mismas que llevaria su
    /// elemento), o `None` si la CSP se lo negaria al elemento y no hay que pedirlo: la peticion
    /// misma podria filtrar datos. Cuentan las del documento y las de `<meta>` que el escaner vio
    /// antes que el parser (sin repetir las que el parser ya puso: el escaner tambien ve lo que
    /// el parser ya leyo; una de solo aviso con el mismo texto no es la misma).
    pub(super) fn preload_lists(&self, dest: Destination, url: &Url, nonce: &str) -> Option<Vec<Vec<String>>> {
        let seen = |p: &CspPolicy| !self.csp_policies.iter().any(|q| q.text() == p.text() && q.disposition() == p.disposition());
        let enforcing = || self.csp_policies.iter().chain(self.scan_csp.iter().filter(|p| seen(p))).filter(|p| p.disposition() == CspDisposition::Enforce);
        let names = match dest {
            Destination::Image => rsm_webapi::CSP_IMG,
            Destination::Style => rsm_webapi::CSP_STYLE,
            Destination::Script => {
                // Sin su nonce, o por `'strict-dynamic'` (no admite los del parser sin nonce).
                if !enforcing().all(|p| p.allows_url(url, &self.url, nonce, true)) {
                    return None;
                }
                let lists: Vec<Vec<String>> = enforcing().filter_map(|p| p.script_url_list(nonce)).map(<[String]>::to_vec).collect();
                return Some(if lists.len() > 8 { vec![Vec::new()] } else { lists });
            }
            _ => return Some(Vec::new()),
        };
        if !enforcing().all(|p| p.allows_nonced(names, url, &self.url, nonce)) {
            return None;
        }
        let all: Vec<CspPolicy> = enforcing().cloned().collect();
        Some(lists(&all, names, nonce))
    }
}

impl crate::view::View {
    /// Anade politicas a las que ya rigen los `<style>` y atributos `style`: los atributos que
    /// habia quedan admitidos y los que vengan hay que juzgarlos.
    pub(crate) fn add_style_csp(&mut self, doc: &rsm_dom::Document, new: &[CspPolicy]) {
        self.style_csp.extend(new.iter().filter(|p| p.effective(rsm_webapi::CSP_STYLE).is_some()).cloned());
        if new.iter().any(|p| p.disposition() == CspDisposition::Enforce && p.effective(rsm_webapi::CSP_STYLE_ATTR).is_some()) {
            let existing = doc.descendants(doc.root()).filter_map(|n| Some((n, doc.element(n)?.attr("style")?)));
            self.styles.set_style_gate(true, existing);
        }
    }
}
