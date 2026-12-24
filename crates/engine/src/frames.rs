//! Marcos (`<iframe>` y `<frame>`): lo que un documento sabe de los suyos. Un `<frame>` va por el
//! mismo camino que un `<iframe>` (la misma peticion al anfitrion, que aplica las mismas politicas),
//! sin `srcdoc`, `sandbox` ni carga diferida, que no tiene; su sitio en la pagina lo da el
//! `<frameset>` (una rejilla, ver `rsm-css`).
//!
//! El contenido de un marco es otra [`crate::Page`], que el anfitrion crea donde le parezca
//! (otro proceso si es de otro sitio). Este documento solo pide que se cargue algo en el marco
//! de un elemento ([`Host::frame_navigate`]), avisa cuando el elemento se va
//! ([`Host::frame_detach`]) y deja en la lista grabada el hueco donde va su contenido (ver
//! [`crate::compose::Composer::frames`]). El marco de un elemento se identifica por una clave
//! que sale de su nodo ([`key`]): la misma que usa `contentWindow` en `rsm-webapi`.
//!
//! El evento `load` del elemento llega cuando el anfitrion avisa con
//! [`crate::Page::frame_loaded`], haya ido bien o mal la carga (un documento no puede saber
//! si el de otro origen fallo), y el `load` de la ventana espera a sus marcos.
//!
//! `<embed src>` y `<object data>` son marcos solo si son un PDF (su `type` lo dice o, sin
//! `type`, la ruta acaba en `.pdf`): los muestra el visor de PDF del navegador, en su propio
//! proceso. Si el navegador no abre los PDF, el marco queda vacio.
//!
//! No soportado: `<object>` y `<embed>` con otros documentos (se muestra el contenido
//! alternativo de `<object>`) y redimensionar los marcos de un `<frameset>` arrastrando sus
//! bordes.

use crate::host::*;
use crate::limits::*;
use crate::page::Doc;
use crate::util::trim;
use rsm_dom::{Element, NodeId};
use std::collections::HashMap;

/// Bytes del atributo `allow` que se pasan al anfitrion (el tope del protocolo con el navegador).
const ALLOW_BYTES: usize = 4096;

/// Las primeras directivas enteras de un `allow` que caben en `max` bytes: cortar una a medias
/// cambiaria su significado (`x 'none'` cortado seria `x`, que vale `'src'`). Una directiva que
/// se cae del todo no da nada a un marco de otro origen (la lista por defecto es `self`).
fn whole_directives(s: &str, max: usize) -> String {
    if s.len() <= max {
        return s.to_string();
    }
    let mut end = 0;
    for (i, _) in s.match_indices(';') {
        if i > max {
            break;
        }
        end = i;
    }
    s[..end].to_string()
}

/// El elemento aloja otro documento.
pub(crate) fn is_frame(e: &Element) -> bool {
    e.is_html("iframe") || e.is_html("frame") || is_pdf_embed(e)
}

/// Atributo con la URL del contenido de un marco.
fn source_attr(e: &Element) -> &'static str {
    if e.is_html("object") { "data" } else { "src" }
}

/// `<embed>` u `<object>` que muestra un PDF.
pub(crate) fn is_pdf_embed(e: &Element) -> bool {
    if !e.is_html("embed") && !e.is_html("object") {
        return false;
    }
    let Some(src) = e.attr(source_attr(e)).map(trim).filter(|s| !s.is_empty()) else { return false };
    match e.attr("type").map(trim).filter(|t| !t.is_empty()) {
        Some(t) => {
            let m = t.split(';').next().unwrap_or("").trim();
            m.eq_ignore_ascii_case("application/pdf") || m.eq_ignore_ascii_case("text/pdf")
        }
        None => {
            let path = src.split(['?', '#']).next().unwrap_or("");
            path.len() >= 4 && path.get(path.len() - 4..).is_some_and(|x| x.eq_ignore_ascii_case(".pdf"))
        }
    }
}

/// Clave del marco de un elemento ante el anfitrion.
pub(crate) fn key(n: NodeId) -> u32 {
    rsm_webapi::frame_key(n)
}

struct Live {
    /// Lo ultimo que se pidio: URL y `srcdoc`.
    wanted: (String, Option<String>),
    /// Un script volvio a poner `src` o `srcdoc`: se navega aunque no haya cambiado.
    again: bool,
    loading: bool,
    /// El elemento tiene caja, segun lo ultimo que se dijo al anfitrion.
    rendered: bool,
    /// Ya termino de cargar lo que se pidio.
    loaded: bool,
}

/// Marcos del documento que tienen (o esperan) contenido.
#[derive(Default)]
pub(crate) struct Frames {
    live: HashMap<NodeId, Live>,
    /// Con `loading=lazy` y aun lejos de lo visible.
    lazy: Vec<NodeId>,
}

fn is_javascript(src: &str) -> bool {
    trim(src).get(..11).is_some_and(|p| p.eq_ignore_ascii_case("javascript:"))
}

impl Frames {
    /// Algun marco sigue cargando: el `load` de la ventana lo espera.
    pub fn loading(&self) -> bool {
        self.live.values().any(|f| f.loading)
    }
    pub fn has_lazy(&self) -> bool {
        !self.lazy.is_empty()
    }
    /// El elemento del marco que el anfitrion conoce como `key_`.
    pub fn node(&self, key_: u32) -> Option<NodeId> {
        self.live.keys().copied().find(|&n| key(n) == key_)
    }
}

impl Doc {
    /// Un `<iframe>` entro en el documento o cambio lo que debe mostrar.
    pub(crate) fn frame_changed(&mut self, host: &mut dyn Host, n: NodeId, scripted: bool) {
        // Una URL `javascript:` la ejecuta la ventana de scripts en el documento en blanco del
        // marco; para el navegador es un `about:blank`.
        if self.dom.scripted() && self.dom.doc().attr(n, "src").is_some_and(is_javascript) {
            let again = self.frames.live.get(&n).is_some_and(|l| l.again);
            self.js(|w| w.javascript_frame(n, again));
        }
        let doc = self.dom.doc();
        let Some(e) = doc.element(n).filter(|e| is_frame(e)) else {
            // Un `<embed>` u `<object>` que deja de ser un PDF deja de ser un marco.
            self.frames.lazy.retain(|x| *x != n);
            if self.frames.live.remove(&n).is_some() {
                host.frame_detach(key(n));
            }
            return;
        };
        if !doc.is_connected(n) {
            return;
        }
        let iframe = e.is_html("iframe");
        let srcdoc = e.attr("srcdoc").filter(|s| iframe && s.len() <= MAX_SRCDOC).map(str::to_string);
        let src = e.attr(source_attr(e)).map(trim).filter(|s| !s.is_empty());
        let joined = src.and_then(|s| self.base.join(s).ok()).filter(|u| u.as_str().len() <= MAX_URL);
        let wanted = match (srcdoc, joined) {
            (Some(s), _) => ("about:srcdoc".to_string(), Some(s)),
            (None, Some(u)) if matches!(u.scheme(), "http" | "https" | "data") => (u.into_string(), None),
            (None, Some(u)) if u.scheme() == "blob" && iframe => self.blob_frame(n, u.into_string()),
            _ => ("about:blank".into(), None),
        };
        match self.frames.live.get(&n) {
            // Un cambio de otro atributo no vuelve a cargar el marco.
            Some(l) if l.wanted == wanted && !l.again => return,
            None if self.frames.live.len() >= MAX_FRAMES => return host.warn("demasiados marcos en el documento", ""),
            _ => {}
        }
        let lazy = iframe && e.attr("loading").is_some_and(|l| trim(l).eq_ignore_ascii_case("lazy")) && self.dom.scripted();
        if lazy && !self.frames.live.contains_key(&n) && !self.view.near_viewport(n) {
            if !self.frames.lazy.contains(&n) {
                self.frames.lazy.push(n);
            }
            return;
        }
        self.frames.lazy.retain(|x| *x != n);
        // `sandbox` solo es de `<iframe>`: un `<frame>` (o un PDF) no lo tiene ni lo hereda. Si un
        // guion lo cambio despues de pedir el documento, va el de entonces.
        let sandbox = if iframe {
            let now = self.dom.doc().attr(n, "sandbox").map(str::to_string);
            self.js(|w| w.requested_sandbox(n)).unwrap_or(now)
        } else {
            None
        };
        let e = self.dom.doc().element(n).expect("es un elemento");
        let req = FrameRequest {
            url: wanted.0.clone(),
            srcdoc: wanted.1.clone(),
            name: window_name(e.attr("name").unwrap_or("")),
            sandbox: sandbox.map(|s| s.chars().take(1024).collect()),
            referrer_policy: e.attr("referrerpolicy").and_then(ReferrerPolicy::parse).or(self.policy),
            // La primera carga y volver a la misma direccion no anaden historial.
            replace: !scripted || self.frames.live.get(&n).is_none_or(|l| l.wanted.0 == wanted.0),
            no_scrollbars: e.attr("scrolling").is_some_and(|s| trim(s).eq_ignore_ascii_case("no")),
            margin: (margin(e.attr("marginwidth")), margin(e.attr("marginheight"))),
            allow: e.attr("allow").filter(|_| e.is_html("iframe")).map(|s| whole_directives(s, ALLOW_BYTES)).unwrap_or_default(),
            allowfullscreen: iframe && e.attr("allowfullscreen").is_some(),
        };
        let rendered = self.frames.live.get(&n).is_none_or(|l| l.rendered);
        // Vaciado, vuelve a verse su documento en blanco.
        if wanted.0 == "about:blank" && self.view.blank.elsewhere.remove(&n) {
            self.view.blank.changed();
        }
        self.frames.live.insert(n, Live { wanted, again: false, loading: true, rendered, loaded: false });
        host.frame_navigate(key(n), req);
    }

    /// Un marco con una URL `blob:` de HTML de esta pagina: su contenido vive aqui, y va como el
    /// de un `srcdoc` con su URL (el navegador comprueba que el origen de la URL sea el de la
    /// pagina).
    fn blob_frame(&self, n: NodeId, url: String) -> (String, Option<String>) {
        // Lo ya cargado sigue aunque la pagina revoque la URL despues.
        if let Some(l) = self.frames.live.get(&n).filter(|l| !l.again && l.wanted.0 == url && l.wanted.1.is_some()) {
            return l.wanted.clone();
        }
        let html = |mime: &str| mime.split(';').next().is_some_and(|m| m.trim().eq_ignore_ascii_case("text/html"));
        match self.dom.script().and_then(|s| s.window.resolve_blob_url(&url)) {
            Some((mime, bytes)) if html(&mime) && bytes.len() <= MAX_SRCDOC => (url, Some(String::from_utf8_lossy(&bytes).into_owned())),
            _ => ("about:blank".into(), None),
        }
    }

    /// El elemento de un marco con un documento del agente salio del documento: ese marco se
    /// desecha y, si el elemento volvio, carga de nuevo, como en los navegadores.
    pub(crate) fn frame_removed(&mut self, host: &mut dyn Host, key_: u32) {
        let Some(n) = self.frames.node(key_) else { return };
        self.frames.live.remove(&n);
        host.frame_detach(key_);
        if self.dom.doc().is_connected(n) {
            self.frame_changed(host, n, false);
        }
    }

    /// Un script puso el atributo `name` (`src` o `srcdoc`) de un marco que ya habia: se vuelve a
    /// cargar aunque el valor sea el mismo (`iframe.src = iframe.src`). Un `src` con `srcdoc` no.
    pub(crate) fn frame_source_set(&mut self, host: &mut dyn Host, n: NodeId, name: &str) {
        let doc = self.dom.doc();
        let shadowed = name == "src" && doc.attr(n, "srcdoc").is_some();
        match self.frames.live.get_mut(&n) {
            Some(l) if !shadowed && doc.is_connected(n) => l.again = true,
            _ => return,
        }
        self.frame_changed(host, n, true);
    }

    /// Un script cambio o quito el `sandbox` de un marco que ya habia: el documento que tiene
    /// sigue igual y el navegador lo usa desde su siguiente carga.
    pub(crate) fn frame_sandbox_set(&mut self, host: &mut dyn Host, n: NodeId) {
        if self.frames.live.contains_key(&n) {
            host.frame_sandbox(key(n), self.dom.doc().attr(n, "sandbox"));
        }
    }

    /// Si la ventana que abra `element` con ese destino tiene `opener`: con nombre, salvo
    /// `rel=noopener` o `noreferrer`; `_blank`, solo con `rel=opener`.
    pub(crate) fn keeps_opener(&self, element: Option<NodeId>, target: &str) -> bool {
        let rel = element.and_then(|n| self.dom.doc().attr(n, "rel")).unwrap_or_default();
        let has = |want: &str| rel.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case(want));
        !has("noopener") && !has("noreferrer") && (has("opener") || !trim(target).eq_ignore_ascii_case("_blank"))
    }

    /// Politica de referente de una navegacion que pide `element` (un enlace o un formulario):
    /// `rel=noreferrer`, su `referrerpolicy` o, si no dice nada, la del documento.
    pub(crate) fn navigation_policy(&self, element: Option<NodeId>) -> Option<ReferrerPolicy> {
        if let Some(e) = element.and_then(|n| self.dom.doc().element(n)) {
            if e.attr("rel").is_some_and(|r| r.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case("noreferrer"))) {
                return Some(ReferrerPolicy::NoReferrer);
            }
            if (e.is_html("a") || e.is_html("area"))
                && let Some(p) = e.attr("referrerpolicy").and_then(ReferrerPolicy::parse)
            {
                return Some(p);
            }
        }
        self.policy
    }

    /// Todos los marcos del documento dejan de existir (el documento se descarta o se rehace).
    pub(crate) fn detach_all_frames(&mut self, host: &mut dyn Host) {
        self.frames.lazy.clear();
        for (n, _) in std::mem::take(&mut self.frames.live) {
            host.frame_detach(key(n));
        }
    }

    /// Los marcos cuyo elemento ya no esta en el documento dejan de existir.
    pub(crate) fn sweep_frames(&mut self, host: &mut dyn Host) {
        if self.frames.live.is_empty() && self.frames.lazy.is_empty() {
            return;
        }
        let doc = self.dom.doc();
        let gone: Vec<NodeId> = self.frames.live.keys().copied().filter(|n| !doc.is_connected(*n)).collect();
        self.frames.lazy.retain(|n| doc.is_connected(*n));
        for n in gone {
            self.frames.live.remove(&n);
            host.frame_detach(key(n));
        }
    }

    /// Los marcos con `loading=lazy` que ya estan cerca de lo visible empiezan a cargar.
    pub(crate) fn start_lazy_frames(&mut self, host: &mut dyn Host) {
        let doc = self.dom.doc();
        let near: Vec<NodeId> = self.frames.lazy.iter().copied().filter(|n| doc.is_connected(*n) && self.view.near_viewport(*n)).collect();
        for n in near {
            self.frames.lazy.retain(|x| *x != n);
            // Ya no espera: se pide como si acabara de entrar.
            let lazy = self.dom.scripted();
            if lazy {
                self.load_frame_now(host, n);
            }
        }
    }

    fn load_frame_now(&mut self, host: &mut dyn Host, n: NodeId) {
        // Marcado como vivo para que `frame_changed` no lo vuelva a aplazar.
        self.frames.live.insert(n, Live { wanted: (String::new(), None), loading: false, rendered: true, again: false, loaded: false });
        // Como en Chrome, uno que esperaba se pide con el `sandbox` que tenga ahora.
        self.js(|w| w.note_frame_request(n));
        self.frame_changed(host, n, false);
    }

    /// Avisa de los marcos cuyo elemento perdio su caja (`display: none`) o la recupero. Con el
    /// layout al dia.
    pub(crate) fn report_rendered_frames(&mut self, host: &mut dyn Host) {
        if self.frames.live.is_empty() {
            return;
        }
        for (n, l) in self.frames.live.iter_mut() {
            let boxed = self.view.layout.bounding_client_rect(*n).is_some();
            if boxed != l.rendered {
                l.rendered = boxed;
                host.frame_rendered(key(*n), boxed);
            }
        }
    }

    /// El marco `key` se queda como estaba: se deja de esperar su carga, sin `load`.
    pub(crate) fn frame_kept(&mut self, key_: u32) {
        if let Some((_, l)) = self.frames.live.iter_mut().find(|(n, _)| key(**n) == key_) {
            l.loading = false;
        }
    }

    /// El anfitrion termino de cargar el marco `key` (bien o mal).
    pub(crate) fn frame_loaded(&mut self, key_: u32) {
        let Some((n, l)) = self.frames.live.iter_mut().find(|(n, _)| key(**n) == key_) else { return };
        l.loading = false;
        // Lo pedido no era el documento en blanco, o el marco cargo otra cosa despues por su
        // cuenta (un formulario, un enlace): su contenido ya no se ve.
        let elsewhere = l.loaded || l.wanted.0 != "about:blank";
        l.loaded = true;
        let n = *n;
        if elsewhere && self.view.blank.elsewhere.insert(n) && self.view.frames.remove(&n).is_some() {
            self.view.canvas.stale = true;
        }
        if self.dom.scripted() && self.dom.doc().is_connected(n) {
            self.loads.push((n, true));
        }
    }

    /// Navega segun `target`: este documento, una pestana nueva u otro marco. `blank` es la
    /// disposicion de una pestana nueva.
    pub(crate) fn go(&mut self, host: &mut dyn Host, target: Option<&str>, mut req: NavigationRequest) {
        let t = target.map(trim).unwrap_or("");
        let blank = t.eq_ignore_ascii_case("_blank");
        let named = !t.is_empty() && !t.eq_ignore_ascii_case("_self") && !blank;
        // `target=_blank rel=opener`: la abre el navegador como una ventana con nombre.
        if blank && req.opener && req.disposition == Disposition::ForegroundTab {
            return host.navigate_frame(None, "_blank", req);
        }
        if named && req.disposition == Disposition::CurrentTab {
            // `_parent`, `_top` o el nombre de un marco: lo resuelve quien conoce el arbol. Si
            // nadie se llama asi, es una pestana nueva.
            if !t.eq_ignore_ascii_case("_parent") && !t.eq_ignore_ascii_case("_top") {
                req.disposition = Disposition::ForegroundTab;
            }
            let name: String = t.chars().take(256).collect();
            return host.navigate_frame(None, &name, req);
        }
        host.navigate(req);
    }
}

/// El `name` de un marco, entero mientras quepa: un reproductor lee de el su configuracion.
fn window_name(s: &str) -> String {
    let mut end = s.len().min(crate::limits::MAX_WINDOW_NAME);
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

/// `marginwidth`/`marginheight`: entero no negativo (lo que sigue a las cifras no cuenta).
pub(crate) fn margin(v: Option<&str>) -> Option<u32> {
    let v = trim(v?).strip_prefix('+').unwrap_or(trim(v?));
    let digits = v.find(|c: char| !c.is_ascii_digit()).map_or(v, |i| &v[..i]);
    digits.parse::<u64>().ok().map(|m| m.min(10_000) as u32)
}

#[cfg(test)]
mod tests {
    #[test]
    fn allow_keeps_whole_directives() {
        let w = super::whole_directives;
        assert_eq!(w("a *; b 'none'", 100), "a *; b 'none'");
        let long = format!("fullscreen; cross-origin-isolated 'none' {}", "https://x.test ".repeat(10));
        assert_eq!(w(&long, 40), "fullscreen", "sin la directiva que no cabe entera");
        assert_eq!(w(&format!("cross-origin-isolated 'none' {}", "x".repeat(50)), 40), "");
        assert_eq!(w("a; b; c", 4), "a; b");
    }
}
