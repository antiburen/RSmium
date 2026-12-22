//! Escribir en `contenteditable` y `designMode`: que editable tiene el teclado, donde cae un
//! clic, como se mueve el cursor y que borra cada tecla. Los cambios del documento los hace la
//! ventana (`w::Window::user_edit`), con sus `beforeinput` e `input`; aqui solo se decide que
//! pedirle y sobre que rango, con las paradas visibles de [`rsm_editing::caret`].
//!
//! Con JavaScript desactivado no hay ventana y no se puede escribir.

use crate::host::{Key, Modifiers};
use crate::input::Align;
use crate::page::Doc;
use rsm_dom::{Document, NodeId};
use rsm_editing::caret::{Stops, caret_rect};
use rsm_editing::point::Point;
use rsm_editing::selection::Selection;
use rsm_webapi as w;

/// Profundidad que se sube buscando el editable.
const MAX_DEPTH: usize = 4096;

/// `n` es editable por su `contenteditable` heredado o, sin el, por `design`.
fn editable(doc: &Document, n: NodeId, design: bool) -> bool {
    for e in std::iter::once(n).chain(doc.ancestors(n)).take(MAX_DEPTH) {
        let Some(v) = doc.attr(e, "contenteditable") else { continue };
        if v.is_empty() || v.eq_ignore_ascii_case("true") || v.eq_ignore_ascii_case("plaintext-only") {
            return true;
        }
        if v.eq_ignore_ascii_case("false") {
            return false;
        }
    }
    // Como Chrome, `designMode` no entra en las sombras.
    design && !doc.is_shadow_root(doc.root_of(n))
}

/// Caracter que forma parte de una palabra para la doble pulsacion.
fn in_word(c: Option<char>) -> bool {
    c.is_some_and(|c| c.is_alphanumeric() || c == '_' || c == '\'')
}

impl Doc {
    /// El editable que contiene a `n`: el ancestro editable mas alto sin salir de lo editable.
    pub(crate) fn editing_host_of(&self, n: NodeId) -> Option<NodeId> {
        if !self.dom.scripted() {
            return None;
        }
        let doc = self.dom.doc();
        let design = doc.design_mode;
        let start = if doc.element(n).is_some() { n } else { doc.get(n)?.parent()? };
        let mut host = None;
        for e in std::iter::once(start).chain(doc.ancestors(start)).take(MAX_DEPTH) {
            if doc.element(e).is_none() || !editable(doc, e, design) {
                break;
            }
            host = Some(e);
            // En `designMode` se edita el cuerpo, no la raiz.
            if design && doc.element(e).is_some_and(|x| x.is_html("body")) {
                break;
            }
        }
        host
    }

    /// El editable que recibe el teclado: el de la seleccion, si es el que tiene el foco.
    pub(crate) fn editing_root(&self) -> Option<NodeId> {
        let s = self.view.selection?;
        let host = self.editing_host_of(s.focus.node)?;
        let doc = self.dom.doc();
        match self.view.ui.focus {
            // Un campo de formulario dentro de lo editable tiene su propio teclado.
            Some(f) if self.kind(f).is_none() && (f == host || self.editing_host_of(f) == Some(host)) => Some(host),
            None if doc.design_mode => Some(host),
            _ => None,
        }
    }

    fn stops(&mut self, root: NodeId) -> Stops {
        self.flush();
        Stops::collect(self.dom.doc(), &self.view.styles, &self.view.layout, root)
    }

    /// El cambio de la seleccion que hace el usuario: se pinta y llega a los scripts.
    pub(crate) fn user_select(&mut self, s: Option<Selection>) {
        self.view.selection = s;
        self.view.canvas.stale = true;
        self.push_selection();
    }

    /// Manda a la ventana la seleccion si ha cambiado desde la ultima vez.
    pub(crate) fn push_selection(&mut self) {
        let s = self.view.selection;
        if !self.dom.scripted() || self.input.synced == s {
            return;
        }
        self.input.synced = s;
        self.js(move |w| match s {
            Some(s) => w.set_selection((s.anchor.node, s.anchor.offset), (s.focus.node, s.focus.offset)),
            None => w.clear_selection(),
        });
    }

    /// Lo que la ventana dice que esta seleccionado tras ejecutar scripts: es la seleccion.
    pub(crate) fn pull_selection(&mut self, window: Option<((NodeId, u32), (NodeId, u32))>) {
        let s = window.map(|(a, f)| Selection { anchor: Point::new(a.0, a.1), focus: Point::new(f.0, f.1) });
        // Un nodo movido sale un momento del arbol: aunque los puntos sean los mismos, hay que
        // volver a ponerla.
        if std::mem::take(&mut self.view.selection_dropped) || s != self.input.synced {
            self.input.synced = s;
            self.view.selection = s;
            self.input.goal_x = None;
            self.view.canvas.stale = true;
        }
    }

    /// Desplaza lo necesario para que se vea el cursor.
    pub(crate) fn reveal_caret(&mut self) {
        self.flush();
        let Some(s) = self.view.selection else { return };
        let doc = self.dom.doc();
        let Some(r) = caret_rect(doc, &self.view.layout, s.focus) else { return };
        let (_, vh) = self.view.env.css_size();
        let element = if doc.element(s.focus.node).is_some() { Some(s.focus.node) } else { doc.get(s.focus.node).and_then(|n| n.parent()) };
        if let Some(e) = element
            && (r.y < 0.0 || r.bottom() > vh || self.clipped(e, r.y, r.bottom()))
        {
            self.reveal(e, Align::Nearest);
        }
    }

    /// El cursor queda fuera de un contenedor con desplazamiento propio.
    fn clipped(&self, n: NodeId, top: f32, bottom: f32) -> bool {
        let doc = self.dom.doc();
        std::iter::successors(Some(n), |a| doc.flat_parent(*a)).take(MAX_DEPTH).any(|a| {
            let m = self.view.layout.scroll_metrics(a);
            m.max_top > 0.0 && self.view.layout.bounding_client_rect(a).is_some_and(|b| top < b.y || bottom > b.bottom())
        })
    }

    /// Pide un cambio a la ventana y deja el cursor a la vista.
    pub(crate) fn user_edit(&mut self, kind: &'static str, data: Option<String>, html: Option<String>, target: Option<(Point, Point)>) {
        self.push_selection();
        let edit = w::UserEdit { kind, data, html, target: target.map(|(a, z)| ((a.node, a.offset), (z.node, z.offset))) };
        self.js(move |w| w.user_edit(edit));
        self.input.goal_x = None;
        self.show_caret();
        self.reveal_caret();
    }

    /// Composicion con IME en el editable: el texto provisional o, con `done`, el definitivo.
    pub(crate) fn user_compose(&mut self, text: String, done: bool) {
        self.push_selection();
        self.js(move |w| w.compose(&text, done));
        self.show_caret();
        self.reveal_caret();
    }

    /// Una tecla con el teclado en un editable. `false` si no la usa.
    pub(crate) fn editable_key(&mut self, key: Key, mods: Modifiers) -> bool {
        let Some(root) = self.editing_root() else { return false };
        let Some(sel) = self.view.selection else { return false };
        if mods.alt || mods.meta {
            return false;
        }
        match key {
            Key::Left | Key::Right | Key::Up | Key::Down | Key::Home | Key::End | Key::PageUp | Key::PageDown => self.editable_move(root, sel, key, mods),
            Key::Backspace | Key::Delete => self.editable_delete(root, sel, key == Key::Backspace, mods.ctrl),
            Key::Enter if !mods.ctrl => {
                let target = self.view.ui.focus.unwrap_or(root);
                if self.dispatch(target, crate::hooks::DomEvent::KeyPress('\r')) && self.editing_root().is_some() {
                    self.user_edit(if mods.shift { "insertLineBreak" } else { "insertParagraph" }, None, None, None);
                }
            }
            // El espacio llega como texto: no desplaza.
            Key::Space if !mods.ctrl => {}
            Key::Other if mods.ctrl => match self.input.vk {
                0x42 => self.user_edit("formatBold", None, None, None),
                0x49 => self.user_edit("formatItalic", None, None, None),
                0x55 => self.user_edit("formatUnderline", None, None, None),
                _ => return false,
            },
            // Las letras llegan como texto.
            Key::Other => {}
            _ => return false,
        }
        true
    }

    pub(crate) fn editable_move(&mut self, root: NodeId, sel: Selection, key: Key, mods: Modifiers) {
        let stops = self.stops(root);
        let doc = self.dom.doc();
        let layout = &self.view.layout;
        let (anchor, mut at) = (stops.index_of(doc, sel.anchor), stops.index_of(doc, sel.focus));
        let collapsed = sel.is_empty();
        let last = stops.len() - 1;
        let mut goal = None;
        let to = match key {
            Key::Left | Key::Right => {
                let forward = key == Key::Right;
                if mods.ctrl {
                    stops.word(at, forward)
                } else if !mods.shift && !collapsed {
                    if forward { at.max(anchor) } else { at.min(anchor) }
                } else if forward {
                    (at + 1).min(last)
                } else {
                    at.saturating_sub(1)
                }
            }
            Key::Home | Key::End if mods.ctrl => {
                if key == Key::Home {
                    0
                } else {
                    last
                }
            }
            Key::Home | Key::End => stops.line_edge(doc, layout, at, key == Key::End),
            _ => {
                let down = matches!(key, Key::Down | Key::PageDown);
                let x = self.input.goal_x.or_else(|| stops.rect(doc, layout, at).map(|r| r.x)).unwrap_or(0.0);
                goal = Some(x);
                let steps = if matches!(key, Key::Up | Key::Down) {
                    1
                } else {
                    let (_, vh) = self.view.env.css_size();
                    let line = stops.rect(doc, layout, at).map_or(20.0, |r| r.h.max(8.0));
                    ((vh / line) as usize).clamp(1, 200)
                };
                for _ in 0..steps {
                    match stops.vertical(doc, layout, at, x, down) {
                        Some(j) => at = j,
                        None => {
                            at = if down { last } else { 0 };
                            break;
                        }
                    }
                }
                at
            }
        };
        let focus = stops.at(to);
        let new = if mods.shift { Selection { anchor: sel.anchor, focus } } else { Selection::caret(focus) };
        self.user_select(Some(new));
        self.input.goal_x = goal;
        self.show_caret();
        self.reveal_caret();
    }

    fn editable_delete(&mut self, root: NodeId, sel: Selection, back: bool, word: bool) {
        let kind = match (back, word) {
            (true, false) => "deleteContentBackward",
            (false, false) => "deleteContentForward",
            (true, true) => "deleteWordBackward",
            (false, true) => "deleteWordForward",
        };
        let target = if sel.is_empty() {
            let stops = self.stops(root);
            let doc = self.dom.doc();
            let i = stops.index_of(doc, sel.focus);
            if word {
                let j = stops.word(i, !back);
                (i != j).then(|| (stops.at(i.min(j)), stops.at(i.max(j))))
            } else {
                stops.delete_range(i, back)
            }
        } else {
            Some(sel.ordered(self.dom.doc()))
        };
        if let Some(t) = target {
            self.user_edit(kind, None, None, Some(t));
        }
    }

    /// La parada de `root` mas cercana al punto, mirando solo el bloque pulsado.
    fn point_at(&mut self, root: NodeId, under: Option<NodeId>, x: f32, y: f32) -> Option<(Stops, usize)> {
        self.flush();
        let doc = self.dom.doc();
        let block = under
            .filter(|u| *u != root && doc.ancestors(*u).any(|a| a == root))
            .and_then(|u| {
                std::iter::once(u).chain(doc.ancestors(u)).take_while(|n| *n != root).find(|n| {
                    self.view.styles.style(*n).is_some_and(|s| !s.layout.display.is_inline_level()) && doc.element(*n).is_some_and(|e| !e.is_html("br"))
                })
            })
            .unwrap_or(root);
        let mut stops = Stops::collect(doc, &self.view.styles, &self.view.layout, block);
        if stops.len() == 1 && block != root {
            stops = Stops::collect(doc, &self.view.styles, &self.view.layout, root);
        }
        let i = stops.nearest(doc, &self.view.layout, x, y)?;
        Some((stops, i))
    }

    /// Pulsacion con el boton izquierdo en el editable `root`.
    pub(crate) fn editable_press(&mut self, root: NodeId, under: Option<NodeId>, x: f32, y: f32, clicks: u8, mods: Modifiers) -> bool {
        let Some((stops, i)) = self.point_at(root, under, x, y) else { return false };
        let at = stops.at(i);
        let s = match clicks {
            0 | 1 => match self.view.selection {
                Some(s) if mods.shift && self.editing_host_of(s.anchor.node) == Some(root) => Selection { focus: at, ..s },
                _ => Selection::caret(at),
            },
            2 => {
                let mut from = i;
                while from > 0 && in_word(stops.ch(from - 1)) {
                    from -= 1;
                }
                let mut to = i;
                while in_word(stops.ch(to)) {
                    to += 1;
                }
                // Como en Windows, la palabra se lleva los espacios que la siguen.
                while to > from && stops.ch(to).is_some_and(|c| c == ' ' || c == '\u{a0}') {
                    to += 1;
                }
                Selection { anchor: stops.at(from), focus: stops.at(to) }
            }
            _ => {
                let mut from = i;
                while from > 0 && stops.ch(from - 1).is_some_and(|c| c != '\n') {
                    from -= 1;
                }
                let mut to = i;
                while stops.ch(to).is_some_and(|c| c != '\n') {
                    to += 1;
                }
                Selection { anchor: stops.at(from), focus: stops.at(to) }
            }
        };
        self.user_select(Some(s));
        self.input.goal_x = None;
        self.input.dragged = clicks > 1;
        self.show_caret();
        true
    }

    /// Arrastre que empezo en un editable: el extremo no sale de el.
    pub(crate) fn editable_drag(&mut self, root: NodeId, x: f32, y: f32) {
        let Some(s) = self.view.selection else { return };
        let stops = self.stops(root);
        let doc = self.dom.doc();
        let Some(i) = stops.nearest(doc, &self.view.layout, x, y) else { return };
        let focus = stops.at(i);
        if focus != s.focus {
            self.user_select(Some(Selection { focus, ..s }));
            self.input.dragged = true;
        }
    }

    /// Selecciona todo el editable.
    pub(crate) fn editable_select_all(&mut self, root: NodeId) {
        let stops = self.stops(root);
        let s = Selection { anchor: stops.at(0), focus: stops.at(stops.len() - 1) };
        self.user_select(Some(s));
    }
}
