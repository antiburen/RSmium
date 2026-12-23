//! Hojas de los arboles de sombra: los `<style>` y `<link rel=stylesheet>` de cada arbol y las
//! hojas adoptadas (`adoptedStyleSheets`) se entregan al motor de estilos por raiz.

use rsm_css::{ParseOptions, StyleSheet};
use rsm_dom::{Document, Namespace, NodeId};
use std::collections::HashMap;
use std::rc::Rc;

/// Hojas analizadas que se recuerdan por su texto (los componentes repetidos las comparten).
const MAX_CACHED_SHEETS: usize = 512;
/// Bytes de texto de hojas recordados como maximo.
const MAX_CACHED_BYTES: usize = 8 << 20;

/// Hojas de una raiz de sombra y, por hoja, la raiz de sus `@scope` sin inicio.
pub(crate) type RootSheets = (NodeId, Vec<Rc<StyleSheet>>, Vec<Option<NodeId>>);

#[derive(Default)]
pub(crate) struct ShadowSheets {
    version: u64,
    cache: HashMap<Rc<str>, Rc<StyleSheet>>,
    cached_bytes: usize,
    had_any: bool,
}

/// Hojas adoptadas: el DOM las guarda opacas; aqui se recuperan las de CSS.
pub(crate) fn adopted(doc: &Document, root: NodeId) -> Vec<Rc<StyleSheet>> {
    doc.adopted_sheets(root).iter().filter_map(|s| s.clone().downcast::<StyleSheet>().ok()).collect()
}

impl ShadowSheets {
    /// Hojas de cada raiz si el documento cambio desde la ultima vez. `None` si no hay nada que hacer.
    /// `linked`: la hoja ya cargada de cada `<link>` de un arbol de sombra.
    /// `allowed`: si la CSP deja aplicar un `<style>` (por su nonce y su texto).
    pub fn collect(
        &mut self,
        doc: &Document,
        base: &str,
        linked: &HashMap<NodeId, Rc<StyleSheet>>,
        allowed: &mut dyn FnMut(&str, &str) -> bool,
    ) -> Option<(Vec<RootSheets>, Vec<Rc<StyleSheet>>)> {
        let any = doc.has_shadow_trees() || doc.adopted_version() > 0;
        if !any && !self.had_any {
            return None;
        }
        self.had_any = any;
        if doc.shadow_sheets_version() == self.version {
            return None;
        }
        self.version = doc.shadow_sheets_version();
        let quirks = doc.quirks_mode == rsm_dom::QuirksMode::Quirks;
        let mut out = Vec::new();
        for root in doc.shadow_roots().collect::<Vec<_>>() {
            let (mut sheets, mut scope_roots) = (Vec::new(), Vec::new());
            for n in doc.descendants(root) {
                let Some(e) = doc.element(n) else { continue };
                // En orden de arbol, como los `<style>`: decide la cascada entre ellas.
                if let Some(sheet) = linked.get(&n) {
                    sheets.push(sheet.clone());
                    scope_roots.push(rsm_css::implicit_scope_root(doc, n));
                }
                if e.namespace != Namespace::Html || !e.is_html("style") {
                    continue;
                }
                let css = e.attr("type").is_none_or(|t| matches!(&*t.trim().to_ascii_lowercase(), "" | "text/css"));
                if !css {
                    continue;
                }
                let text = doc.text_content(n);
                if text.trim().is_empty() || !allowed(e.attr("nonce").unwrap_or(""), &text) {
                    continue;
                }
                sheets.push(self.parse(&text, base, quirks, e.attr("media")));
                scope_roots.push(rsm_css::implicit_scope_root(doc, n));
            }
            sheets.extend(adopted(doc, root));
            // En las adoptadas, el anfitrion.
            scope_roots.resize(sheets.len(), doc.shadow_host(root));
            out.push((root, sheets, scope_roots));
        }
        Some((out, adopted(doc, doc.root())))
    }

    /// Olvida la version vista: la proxima vez se reune todo.
    pub fn reset(&mut self) {
        self.version = u64::MAX;
    }

    fn parse(&mut self, text: &str, base: &str, quirks: bool, media: Option<&str>) -> Rc<StyleSheet> {
        let key: Rc<str> = match media {
            Some(m) => format!("{m}\u{0}{text}").into(),
            None => text.into(),
        };
        if let Some(s) = self.cache.get(&key) {
            return s.clone();
        }
        let mut sheet = StyleSheet::parse(text, ParseOptions { quirks, base: Some(base.into()) });
        if let Some(m) = media {
            sheet.media = rsm_css::MediaList::parse_str(m);
        }
        let sheet = Rc::new(sheet);
        if self.cache.len() >= MAX_CACHED_SHEETS || self.cached_bytes + key.len() > MAX_CACHED_BYTES {
            self.cache.clear();
            self.cached_bytes = 0;
        }
        self.cached_bytes += key.len();
        self.cache.insert(key, sheet.clone());
        sheet
    }
}
