//! Las vistas de los documentos en blanco de los marcos. Cada uno tiene la suya, con sus estilos
//! y su layout, dentro de la del documento que lo contiene y del tamano de su elemento. Se hace
//! cuando alguien le pregunta por estilo o geometria y se suelta cuando el documento se retira.
//! Lo que le llega del documento es lo de [`w::FrameView`], con el mismo codigo que atiende a la
//! pagina: mientras, la vista prestada es la del documento en blanco.

use super::*;
use crate::view::{Env, FRAME_SHAPE_CACHE};
use rsm_css::values::Visibility;
use w::{FrameStep, FrameView, Host};

impl Bridge {
    pub(super) fn open_frame(
        &mut self,
        chain: &[FrameStep],
        outer: &Document,
        step: FrameStep,
        inner: &Document,
        policies: &[w::CspPolicy],
        paint: bool,
    ) -> bool {
        let now = self.clock.view_now();
        let mut loan = self.view.borrow_mut();
        let Some(v) = loan.as_deref_mut().and_then(|top| at(top, chain)) else { return false };
        v.open_frame(outer, now, step, inner, policies, paint)
    }

    pub(super) fn with_frame(&mut self, chain: &[FrameStep], f: &mut dyn FnMut(&mut dyn FrameView)) {
        let Some(mut top) = self.view.borrow_mut().take() else { return };
        if let Some((last, path)) = chain.split_last()
            && let Some(parent) = at(&mut top, path)
            && parent.frames.get(&last.element).is_some_and(|c| c.0 == last.document)
            && let Some((document, view)) = parent.frames.remove(&last.element)
        {
            let picture = view.blank.picture;
            *self.view.borrow_mut() = Some(view);
            f(&mut FrameBridge(self));
            if let Some(view) = self.view.borrow_mut().take() {
                // Se ve distinto: quien lo contiene se vuelve a grabar.
                parent.canvas.stale |= view.blank.picture != picture;
                parent.frames.insert(last.element, (document, view));
            }
        }
        *self.view.borrow_mut() = Some(top);
    }

    pub(super) fn close_frame(&mut self, chain: &[FrameStep], step: FrameStep) {
        let mut loan = self.view.borrow_mut();
        if let Some(v) = loan.as_deref_mut().and_then(|top| at(top, chain))
            && v.frames.get(&step.element).is_some_and(|c| c.0 == step.document)
        {
            v.frames.remove(&step.element);
            v.canvas.stale = true;
        }
    }
}

/// La vista del documento en blanco al final de `chain`.
fn at<'a>(mut v: &'a mut View, chain: &[FrameStep]) -> Option<&'a mut View> {
    for step in chain {
        let (document, child) = v.frames.get_mut(&step.element)?;
        if *document != step.document {
            return None;
        }
        v = child;
    }
    Some(v)
}

impl View {
    /// Hace o pone al tamano de ahora la vista de `inner`, el documento en blanco que muestra el
    /// marco `step` de `doc`. `false` si el elemento no tiene caja o, con `paint`, si no se ve.
    fn open_frame(&mut self, doc: &Document, now: Instant, step: FrameStep, inner: &Document, policies: &[w::CspPolicy], paint: bool) -> bool {
        self.flush_for_script(doc, now);
        let Some(env) = self.frame_env(doc, step.element) else { return false };
        let hidden = || self.styles.style(step.element).is_none_or(|s| s.inherited.visibility != Visibility::Visible);
        if paint && (env.width == 0 || env.height == 0 || self.blank.elsewhere.contains(&step.element) || hidden()) {
            return false;
        }
        match self.frames.get_mut(&step.element) {
            Some((document, view)) if *document == step.document => {
                let old = &view.env;
                if (old.width, old.height, old.scale, old.zoom) != (env.width, env.height, env.scale, env.zoom)
                    || (old.dark, old.visible, old.no_scrollbars, old.frame_margin) != (env.dark, env.visible, env.no_scrollbars, env.frame_margin)
                {
                    view.environment_changed(env);
                }
            }
            _ => {
                let mut view = View::with_shape_cache(env, &self.shared.base(), FRAME_SHAPE_CACHE);
                view.restrict_blank_styles(policies);
                let sheets: Vec<NodeId> = inner.descendants(inner.root()).filter(|n| inner.element(*n).is_some_and(|e| e.is_style())).collect();
                for n in sheets {
                    view.install_style(inner, n);
                }
                self.frames.insert(step.element, (step.document, Box::new(view)));
            }
        }
        true
    }

    /// El entorno del documento de un marco: el de esta pagina con el tamano de la caja de
    /// contenido de su elemento.
    fn frame_env(&self, doc: &Document, n: NodeId) -> Option<Env> {
        if self.layout.client_rects(n).is_empty() {
            return None;
        }
        let st = self.styles.style(n)?;
        let e = doc.element(n)?;
        let c = self.layout.client_rect(n);
        // Hacia arriba: redondeando al pixel mas cercano, con una escala de 1,25 un marco de 301 px
        // veria 300. El margen quita el error de la multiplicacion.
        let physical = |size: f32, a: &str, b: &str| ((size - px(&st, a) - px(&st, b)).max(0.0) * self.env.px() - 0.01).ceil() as u32;
        Some(Env {
            width: physical(c.w, "padding-left", "padding-right"),
            height: physical(c.h, "padding-top", "padding-bottom"),
            subframe: true,
            composited: false,
            no_scrollbars: e.attr("scrolling").is_some_and(|v| v.eq_ignore_ascii_case("no")),
            frame_margin: (crate::frames::margin(e.attr("marginwidth")), crate::frames::margin(e.attr("marginheight"))),
            video_overlay: false,
            gl_overlay: false,
            ..self.env.clone()
        })
    }

    /// Las politicas con las que nace un documento en blanco, antes de leer sus estilos. Los
    /// atributos `style` que ya tuviera no quedan admitidos: la politica es anterior a ellos.
    fn restrict_blank_styles(&mut self, policies: &[w::CspPolicy]) {
        self.style_csp = policies.iter().filter(|p| p.effective(w::CSP_STYLE).is_some()).cloned().collect();
        if policies.iter().any(|p| p.disposition() == w::CspDisposition::Enforce && p.effective(w::CSP_STYLE_ATTR).is_some()) {
            self.styles.set_style_gate(true, std::iter::empty());
        }
    }

    /// El `<style>` de `n` o de dentro de el hay que volver a leerlo.
    fn blank_styles_changed(&mut self, doc: &Document, n: NodeId) {
        for s in std::iter::once(n).chain(doc.descendants(n)) {
            if doc.element(s).is_some_and(|e| e.is_style()) {
                self.style_changed(doc, s);
            }
        }
    }
}

/// El puente mientras la vista prestada es la de un documento en blanco: solo lo de la lista, y
/// nada de lo que la pagina apunta para si.
struct FrameBridge<'a>(&'a mut Bridge);

impl FrameView for FrameBridge<'_> {
    fn viewport(&mut self) -> w::Viewport {
        self.0.viewport()
    }
    fn client_rects(&mut self, doc: &Document, node: NodeId) -> Vec<w::Rect> {
        self.0.client_rects(doc, node)
    }
    fn range_rects(&mut self, doc: &Document, start: (NodeId, u32), end: (NodeId, u32)) -> Vec<w::Rect> {
        self.0.range_rects(doc, start, end)
    }
    fn scroll_metrics(&mut self, doc: &Document, node: Option<NodeId>) -> w::ScrollMetrics {
        self.0.scroll_metrics(doc, node)
    }
    fn scroll(&mut self, doc: &Document, node: Option<NodeId>, to: (f64, f64), behavior: w::ScrollBehavior, relative: bool) {
        self.0.scroll(doc, node, to, behavior, relative);
    }
    fn offset_box(&mut self, doc: &Document, node: NodeId) -> w::OffsetBox {
        self.0.offset_box(doc, node)
    }
    fn box_sizes(&mut self, doc: &Document, node: NodeId) -> Option<w::BoxSizes> {
        self.0.box_sizes(doc, node)
    }
    fn element_from_point(&mut self, doc: &Document, x: f64, y: f64) -> Option<NodeId> {
        self.0.element_from_point(doc, x, y)
    }
    fn elements_from_point(&mut self, doc: &Document, x: f64, y: f64) -> Vec<NodeId> {
        self.0.elements_from_point(doc, x, y)
    }
    fn computed_style(&mut self, doc: &Document, node: NodeId, pseudo: Option<&str>) -> Option<w::Computed> {
        self.0.computed_style(doc, node, pseudo)
    }
    fn resolved_style(&mut self, doc: &Document, node: NodeId, pseudo: Option<&str>) -> Option<w::Computed> {
        self.0.resolved_style(doc, node, pseudo)
    }
    fn used_value(&mut self, doc: &Document, node: NodeId, pseudo: Option<&str>, property: &str) -> Option<String> {
        self.0.used_value(doc, node, pseudo, property)
    }
    fn media_matches(&mut self, query: &str) -> bool {
        self.0.media_matches(query)
    }
    fn style_sheets(&mut self, doc: &Document) -> Vec<w::SheetInfo> {
        self.0.style_sheets(doc)
    }
    fn style_sheet(&mut self, id: u64) -> Option<Rc<w::SheetRules>> {
        self.0.style_sheet(id)
    }
    fn modify_style_sheet(&mut self, id: u64, f: &mut dyn FnMut(&mut w::SheetRules)) -> bool {
        self.0.modify_style_sheet(id, f)
    }
    fn node_inserted(&mut self, doc: &Document, node: NodeId) {
        self.0.view((), |v, _| {
            v.node_inserted(doc, node);
            v.blank_styles_changed(doc, node);
        });
    }
    fn node_removed(&mut self, doc: &Document, parent: NodeId, node: NodeId, prev: Option<NodeId>, next: Option<NodeId>) {
        self.0.view((), |v, _| v.node_removed(doc, parent, node, prev, next));
    }
    fn attribute_changed(&mut self, doc: &Document, node: NodeId, name: &str, old: Option<&str>) {
        self.0.view((), |v, _| match name {
            "" => v.control_noted(doc, node),
            _ => v.attribute_changed(doc, node, name, old),
        });
    }
    fn control_synced(&mut self, doc: &Document, node: NodeId, state: &w::ControlState) {
        self.0.view((), |v, _| {
            v.mirror_control(doc, node, state);
        });
    }
    fn text_changed(&mut self, doc: &Document, parent: NodeId) {
        self.0.view((), |v, _| {
            v.text_changed(doc, parent);
            if doc.element(parent).is_some_and(|e| e.is_style()) {
                v.style_changed(doc, parent);
            }
        });
    }
    fn cssom_style(&mut self, node: NodeId, text: &str) {
        self.0.cssom_style(node, text);
    }
    fn style_attr_applied(&mut self, doc: &Document, node: NodeId) -> bool {
        self.0.style_attr_applied(doc, node)
    }
    fn prepare_paint(&mut self, doc: &Document) {
        self.0.view((), |v, now| v.prepare_picture(doc, now));
    }
    fn csp_added(&mut self, doc: &Document, header: &str) {
        let policies = w::CspPolicy::parse_list(header);
        self.0.view((), |v, _| v.add_style_csp(doc, &policies));
    }
}
