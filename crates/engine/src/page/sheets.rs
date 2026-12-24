//! Hojas de estilo (`<link>`, `@import`, `<style>`) y el icono de la pagina.

use super::{Doc, Fetch, Loading};
use crate::host::*;
use crate::images::looks_like_svg;
use crate::limits::*;
use crate::util::trim;
use crate::view::{SheetSlot, View, allowed};
use rsm_css::{MediaList, Origin, StyleSheet};
use rsm_dom::NodeId;
use rsm_url::Url;
use std::rc::Rc;

impl Doc {
    /// Posicion de la hoja de un elemento, en el orden en que aparecen.
    pub(crate) fn slot(&mut self, owner: Option<NodeId>, href: Option<String>, media: Option<String>) -> usize {
        self.view.slots.push(SheetSlot { id: None, loading: true, blocking: true, holds_scripts: false, owner, href, media, source: None, scoped: None });
        self.view.slots.len() - 1
    }

    /// Las hojas puestas desde `from`, que vienen del analizador, frenan a sus scripts.
    pub(crate) fn hold_scripts_for(&mut self, from: usize) {
        for s in &mut self.view.slots[from..] {
            s.holds_scripts = s.blocking;
        }
    }

    /// Falta alguna hoja que los scripts del analizador tienen que esperar, como en Chrome.
    pub(crate) fn scripts_held(&self) -> bool {
        self.dom.scripted() && self.view.slots.iter().any(|s| s.loading && s.holds_scripts)
    }

    /// Retira las hojas que salieron de un elemento (lo quitaron o cambio su contenido).
    pub(crate) fn drop_sheets(&mut self, owner: NodeId) {
        let (mut changed, mut scoped) = (false, false);
        for i in 0..self.view.slots.len() {
            if self.view.slots[i].owner != Some(owner) {
                continue;
            }
            let s = &mut self.view.slots[i];
            (s.owner, s.loading) = (None, false);
            scoped |= s.scoped.take().is_some();
            if let Some(id) = s.id.take() {
                self.view.styles.remove_sheet(id);
                changed = true;
            }
            self.loading.retain(|_, l| l.slot != Some(i));
        }
        if changed {
            self.view.sheets_changed();
        }
        if scoped {
            self.view.shadow_changed();
        }
    }

    /// Retira las hojas de los elementos que ya no estan en el documento.
    pub(crate) fn prune_sheets(&mut self) {
        let gone: Vec<NodeId> = {
            let doc = self.dom.doc();
            self.view.slots.iter().filter_map(|s| s.owner).filter(|o| !doc.is_connected(*o)).collect()
        };
        for o in gone {
            self.drop_sheets(o);
        }
    }

    pub(super) fn new_loading(&mut self, l: Loading) -> u32 {
        self.next_load += 1;
        self.loading.insert(self.next_load, l);
        self.next_load
    }

    /// Un `<link>` que pasa a apuntar a otra parte suelta la peticion anterior, como Chrome. Al
    /// quitar el elemento, en cambio, la peticion sigue y `load` la espera.
    pub(crate) fn abandon_sheet(&mut self, host: &mut dyn Host, n: NodeId) {
        let now = self.dom.doc().element(n).and_then(|e| self.base.join(trim(e.attr("href")?)).ok());
        let stale = |f: &Fetch| {
            let Fetch::Sheet(l) = f else { return false };
            let slot = self.loading.get(l).and_then(|l| l.slot).map(|at| &self.view.slots[at]);
            slot.is_some_and(|s| s.owner == Some(n) && s.href.as_deref() != now.as_ref().map(Url::as_str))
        };
        let stale: Vec<RequestId> = self.fetches.iter().filter(|(_, f)| stale(f)).map(|(id, _)| *id).collect();
        for id in stale {
            self.fetches.remove(&id);
            self.buffers.remove(&id);
            if id < RequestId::MAX / 2 {
                host.cancel_fetch(id);
            }
            self.next_queued(host);
        }
    }

    /// Un script cambio solo el `media` de un `<link>` cuya hoja ya esta o esta llegando: se le
    /// pone el nuevo sin volver a pedirla ni avisar otra vez con `load`, como Chrome (la receta
    /// `media=print onload="this.media='all'"` depende de ello). `false` si hay que cargarla.
    pub(crate) fn retarget_sheet(&mut self, n: NodeId) -> bool {
        let Some(e) = self.dom.doc().element(n) else { return false };
        if e.attr("disabled").is_some() || !e.attr("rel").is_some_and(|r| r.split_ascii_whitespace().any(|w| w.eq_ignore_ascii_case("stylesheet"))) {
            return false;
        }
        let media = e.attr("media").map(str::to_string);
        let Some(url) = e.attr("href").map(trim).filter(|h| !h.is_empty()).and_then(|h| self.base.join(h).ok()) else { return false };
        let Some(at) = self.view.slots.iter().rposition(|s| s.owner == Some(n)) else { return false };
        let slot = &mut self.view.slots[at];
        if slot.href.as_deref() != Some(url.as_str()) || slot.media == media || !(slot.loading || slot.id.is_some() || slot.scoped.is_some()) {
            return false;
        }
        slot.media.clone_from(&media);
        let list = media.as_deref().map(MediaList::parse_str).unwrap_or_default();
        if let Some(l) = self.loading.values_mut().find(|l| l.slot == Some(at)) {
            if let Some(s) = &mut l.sheet {
                s.media = list.clone();
            }
            l.media = media;
        }
        if let Some(s) = &mut slot.scoped {
            Rc::make_mut(s).media = list;
            self.view.shadow_changed();
        } else if let Some(s) = slot.id.and_then(|id| self.view.styles.sheet_mut(id)) {
            s.media = list;
            self.view.sheets_changed();
        }
        true
    }

    /// La hoja de una instruccion `<?xml-stylesheet?>`, como la de un `<link>`.
    pub(crate) fn xml_stylesheet(&mut self, host: &mut dyn Host, n: NodeId, href: &str, media: Option<String>) {
        let Some(url) = self.base.join(trim(href)).ok().filter(allowed) else { return };
        if self.sheets >= MAX_SHEETS {
            return;
        }
        self.sheets += 1;
        let blocking = media.as_deref().is_none_or(|m| MediaList::parse_str(m).matches(self.view.styles.device()));
        let slot = self.slot(Some(n), Some(url.as_str().to_string()), media.clone());
        self.view.slots[slot].blocking = blocking;
        let id = self.new_loading(Loading {
            slot: Some(slot),
            parent: None,
            sheet: None,
            pending: 0,
            depth: 0,
            url: url.as_str().into(),
            media,
            integrity: None,
            nonce: String::new(),
        });
        let req = self.request(url.as_str(), Destination::Style, None, None);
        self.start(host, req, Fetch::Sheet(id));
    }

    pub(crate) fn link(&mut self, host: &mut dyn Host, n: NodeId) {
        let doc = self.dom.doc();
        let Some(e) = doc.element(n) else { return };
        let rel = e.attr("rel").unwrap_or("").to_ascii_lowercase();
        let has = |w: &str| rel.split_ascii_whitespace().any(|r| r == w);
        // En un arbol de sombra solo cuentan las hojas de estilo, que valen dentro de el.
        let scoped = doc.containing_shadow_root(n).is_some();
        if scoped && !has("stylesheet") {
            return;
        }
        let Some(url) = e.attr("href").map(trim).filter(|h| !h.is_empty()).and_then(|h| self.base.join(h).ok()).filter(allowed) else { return };
        super::hints::connection_hint(&mut self.hinted, host, &rel, &url, e.attr("crossorigin"));
        let (cors, policy) = (e.attr("crossorigin").map(str::to_string), e.attr("referrerpolicy").map(str::to_string));
        if has("modulepreload") {
            self.js(|w| w.preload_module(n));
            return self.drain(host);
        }
        // `<link rel=preload as=...>`: se pide y avisa con `load` o `error` (los cargadores de
        // modulos AMD esperan ese `load` para insertar el `<script>`). Sin `as` valido, nada.
        // El destino de `as` es el que juzga la CSP; `crossorigin` y `referrerpolicy`, los del enlace.
        if has("preload") {
            let dest = match &*e.attr("as").map(|a| trim(a).to_ascii_lowercase()).unwrap_or_default() {
                "script" => Destination::Script,
                "style" => Destination::Style,
                "image" => Destination::Image,
                "font" => Destination::Font,
                "audio" | "video" | "track" => Destination::Media,
                "worker" => Destination::Worker,
                "fetch" | "json" => Destination::Empty,
                _ => return,
            };
            let mut req = self.request(url.as_str(), dest, cors.as_deref(), policy.as_deref());
            req.priority = Priority::hint(e.attr("fetchpriority")).unwrap_or_default();
            // Un worker se pide siempre del mismo origen, como lo hara `new Worker`.
            if dest == Destination::Worker && cors.is_none() {
                (req.mode, req.credentials) = (RequestMode::SameOrigin, Credentials::SameOrigin);
            }
            return self.start(host, req, Fetch::Preload(n, false));
        }
        // Una hoja alternativa no se aplica, pero Chrome la pide y `load` la espera.
        if has("stylesheet") && has("alternate") && !scoped && e.attr("disabled").is_none() {
            let req = self.request(url.as_str(), Destination::Style, cors.as_deref(), policy.as_deref());
            return self.start(host, req, Fetch::Preload(n, true));
        }
        let (style, icon) = (has("stylesheet") && !has("alternate"), has("icon") && !scoped);
        let css = e.attr("type").is_none_or(|t| matches!(&*trim(t).to_ascii_lowercase(), "" | "text/css"));
        let disabled = e.attr("disabled").is_some();
        let (media, integrity) = (e.attr("media").map(str::to_string), e.attr("integrity").map(str::to_string));
        let nonce = e.attr("nonce").unwrap_or("").to_string();
        if style {
            // Cada componente repetido enlaza la suya: las de sombra tienen su propio tope.
            let (count, max) = if scoped { (self.scoped_sheets, MAX_SCOPED_SHEETS) } else { (self.sheets, MAX_SHEETS) };
            if !css || disabled || count >= max {
                return;
            }
            // Una hoja que no se aplica a esta pantalla se descarga igual, como en Chrome (avisa
            // con `load`, y la pagina puede cambiar despues su `media`), pero no retiene el pintado.
            let blocking = media.as_deref().is_none_or(|m| MediaList::parse_str(m).matches(self.view.styles.device()));
            if scoped {
                self.scoped_sheets += 1;
            } else {
                self.sheets += 1;
            }
            let slot = self.slot(Some(n), Some(url.as_str().to_string()), media.clone());
            self.view.slots[slot].blocking = blocking;
            let id = self.new_loading(Loading {
                slot: Some(slot),
                parent: None,
                sheet: None,
                pending: 0,
                depth: 0,
                url: url.as_str().into(),
                media,
                integrity,
                nonce,
            });
            let req = self.request(url.as_str(), Destination::Style, cors.as_deref(), policy.as_deref());
            self.start(host, req, Fetch::Sheet(id));
        } else if icon && self.icon.is_none() {
            self.icon = Some(n);
            let req = self.request(url.as_str(), Destination::Image, cors.as_deref(), policy.as_deref());
            self.start(host, req, Fetch::Icon);
        }
    }

    /// Analiza el texto de una hoja y pide las que importa.
    pub(crate) fn parse_sheet(&mut self, host: &mut dyn Host, id: u32, text: &str) {
        let Some(l) = self.loading.get(&id) else { return };
        let (base, depth) = (l.url.clone(), l.depth);
        let opts = View::parse_options(self.dom.doc(), &base);
        let mut sheet = StyleSheet::parse(text, opts);
        if let Some(m) = &l.media {
            sheet.media = MediaList::parse_str(m);
        }
        let mut imports = Vec::new();
        for (index, rule) in sheet.pending_imports() {
            // Con un `media` que hoy no toca tambien se pide, como Chrome: puede tocar despues.
            let wanted = rule.supports != Some(false);
            let url = Url::parse(&base).ok().and_then(|b| b.join(trim(&rule.url.url)).ok()).filter(allowed);
            if let Some(u) = url.filter(|_| wanted && depth < MAX_IMPORT_DEPTH && self.sheets < MAX_SHEETS) {
                self.sheets += 1;
                imports.push((index, u));
            }
        }
        if let Some(l) = self.loading.get_mut(&id) {
            l.pending = imports.len();
            l.sheet = Some(sheet);
        }
        if imports.is_empty() {
            return self.sheet_ready(host, id);
        }
        for (index, u) in imports {
            let child = self.new_loading(Loading {
                slot: None,
                parent: Some((id, index)),
                sheet: None,
                pending: 0,
                depth: depth + 1,
                url: u.as_str().into(),
                media: None,
                integrity: None,
                nonce: String::new(),
            });
            let req = self.request(u.as_str(), Destination::Style, None, None);
            self.start(host, req, Fetch::Sheet(child));
        }
    }

    /// La hoja y todo lo que importa estan completos.
    fn sheet_ready(&mut self, host: &mut dyn Host, id: u32) {
        let sheet = self.loading.get_mut(&id).and_then(|l| l.sheet.take());
        self.sheet_done(host, id, sheet);
    }

    pub(crate) fn sheet_done(&mut self, host: &mut dyn Host, id: u32, sheet: Option<StyleSheet>) {
        let Some(l) = self.loading.remove(&id) else { return };
        if let Some((parent, index)) = l.parent {
            let Some(p) = self.loading.get_mut(&parent) else { return };
            if let (Some(s), Some(ps)) = (sheet, p.sheet.as_mut()) {
                ps.resolve_import(index, Rc::new(s));
            }
            p.pending = p.pending.saturating_sub(1);
            if p.pending == 0 && p.sheet.is_some() {
                self.sheet_ready(host, parent);
            }
            return;
        }
        let Some(at) = l.slot.filter(|at| *at < self.view.slots.len()) else { return };
        self.view.slots[at].loading = false;
        if let Some(o) = self.view.slots[at].owner.filter(|_| self.dom.scripted() && self.view.slots[at].href.is_some()) {
            self.loads.push((o, sheet.is_some()));
        }
        let shadow = self.view.slots[at].owner.is_some_and(|o| self.dom.doc().containing_shadow_root(o).is_some());
        if shadow && let Some(s) = sheet {
            // Los componentes repetidos comparten la hoja analizada.
            let href = &self.view.slots[at].href;
            let same = self.view.slots.iter().filter(|x| x.href == *href).find_map(|x| x.scoped.clone().filter(|p| **p == s));
            self.view.slots[at].scoped = Some(same.unwrap_or_else(|| Rc::new(s)));
            self.view.shadow_changed();
        } else if let Some(s) = sheet {
            let next = self.view.slots[at + 1..].iter().find_map(|s| s.id);
            let owner = self.view.slots[at].owner;
            let styles = &mut self.view.styles;
            let sid = match next {
                Some(b) => styles.insert_sheet_before(Rc::new(s), Origin::Author, b),
                None => styles.add_sheet(Rc::new(s), Origin::Author),
            };
            if let Some(o) = owner {
                styles.set_sheet_owner(sid, o);
            }
            self.view.slots[at].id = Some(sid);
            self.view.sheets_changed();
        }
        if !self.view.slots.iter().any(|s| s.loading) {
            // Lo que estaba retenido ya se puede pintar.
            self.view.canvas.stale = true;
        }
    }

    // --- Imagenes ---

    pub(crate) fn favicon(&mut self, host: &mut dyn Host, bytes: &[u8]) {
        if looks_like_svg(bytes) {
            return;
        }
        let limits = rsm_image::Limits { max_pixels: 1 << 22, max_bytes: 16 << 20, max_dimension: 2048 };
        let Ok(img) = rsm_image::decode(bytes, &limits) else { return };
        // Reduccion por puntos a 32 px de lado como mucho y sin premultiplicar.
        let k = (img.width.max(img.height) as f32 / 32.0).max(1.0);
        let (w, h) = (((img.width as f32 / k) as u32).max(1), ((img.height as f32 / k) as u32).max(1));
        let mut out = Vec::with_capacity((w * h * 4) as usize);
        for y in 0..h {
            for x in 0..w {
                let (sx, sy) = (((x as f32 + 0.5) * k) as u32, ((y as f32 + 0.5) * k) as u32);
                let at = ((sy.min(img.height - 1) * img.width + sx.min(img.width - 1)) * 4) as usize;
                let p = &img.rgba[at..at + 4];
                let a = u32::from(p[3]);
                let un = |c: u8| (u32::from(c) * 255).checked_div(a).unwrap_or(0).min(255) as u8;
                out.extend_from_slice(&[un(p[0]), un(p[1]), un(p[2]), p[3]]);
            }
        }
        host.set_favicon(w, h, out);
    }
}
