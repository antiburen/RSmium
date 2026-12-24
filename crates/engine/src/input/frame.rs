//! La entrada sobre los documentos en blanco de los marcos.
//!
//! La atienden las mismas funciones que la de la pagina: mientras, el [`Doc`] tiene puestos la
//! vista, el arbol y el [`InputState`] del documento de dentro ([`Doc::in_frame`]) y guarda los
//! de quien lo contiene. Antes de ejecutar un script se vuelve a poner lo de arriba, porque los
//! scripts ven siempre la vista de la pagina, y despues se baja otra vez (ver `Doc::js`). Si
//! entre tanto el marco dejo de mostrar ese documento, lo que quede por hacer cae en un
//! sustituto vacio.

use super::InputState;
use crate::page::Doc;
use crate::paint::blankframe::frame_point;
use crate::view::{FRAME_SHAPE_CACHE, View};
use rsm_layout::Hit;
use rsm_webapi::{FrameStep, Tree};
use std::time::Instant;

/// Lo que se guarda de quien contiene al documento que se esta atendiendo.
pub(crate) struct Level {
    step: FrameStep,
    /// El marco ya no muestra ese documento: lo puesto es un sustituto.
    gone: bool,
    view: Box<View>,
    tree: Tree,
    input: InputState,
}

impl InputState {
    /// Toma de `from` lo que es del usuario y no de un documento: teclas, boton, movimiento y lo
    /// que se le dijo al anfitrion del cursor y del enlace.
    fn take_over(&mut self, from: &mut InputState) {
        (self.mods, self.left, self.vk, self.movement, self.at) = (from.mods, from.left, from.vk, from.movement, from.at);
        std::mem::swap(&mut self.cursor, &mut from.cursor);
        std::mem::swap(&mut self.link, &mut from.link);
    }
}

impl Doc {
    /// Se esta atendiendo el documento en blanco de un marco.
    pub(crate) fn in_blank_frame(&self) -> bool {
        !self.levels.is_empty()
    }

    /// Atiende `f` en el documento del marco `step`. `false` si ya no se muestra.
    pub(crate) fn in_frame(&mut self, step: FrameStep, f: impl FnOnce(&mut Doc)) -> bool {
        if !self.dive(step) {
            return false;
        }
        f(self);
        self.rise();
        true
    }

    /// Pone lo del documento del marco `step` del que se esta atendiendo. `false`, sin cambiar
    /// nada, si ya no se muestra.
    fn dive(&mut self, step: FrameStep) -> bool {
        if self.view.frames.get(&step.element).is_none_or(|c| c.0 != step.document) {
            return false;
        }
        let path: Vec<_> = self.levels.iter().map(|l| l.step).chain([step]).map(|s| (s.element, s.document)).collect();
        let mut tree = Tree::empty();
        if !self.dom.script_mut().is_some_and(|s| s.window.swap_frame_tree(&path, &mut tree)) {
            return false;
        }
        let Some((_, mut view)) = self.view.frames.remove(&step.element) else { return false };
        let input = view.frame_input.take().map_or_else(InputState::default, |i| *i);
        self.enter(step, false, view, tree, input);
        true
    }

    fn enter(&mut self, step: FrameStep, gone: bool, view: Box<View>, tree: Tree, mut input: InputState) {
        input.take_over(&mut self.input);
        let view = self.view.replace(view);
        let tree = self.dom.replace_tree(tree);
        let input = std::mem::replace(&mut self.input, input);
        self.levels.push(Level { step, gone, view, tree, input });
    }

    /// Vuelve a lo de quien contiene al documento que se atendia.
    fn rise(&mut self) {
        let Some(mut level) = self.levels.pop() else { return };
        level.input.take_over(&mut self.input);
        let mut view = self.view.replace(level.view);
        let mut tree = self.dom.replace_tree(level.tree);
        let input = std::mem::replace(&mut self.input, level.input);
        if level.gone {
            return;
        }
        let path: Vec<_> = self.levels.iter().map(|l| l.step).chain([level.step]).map(|s| (s.element, s.document)).collect();
        if let Some(s) = self.dom.script_mut() {
            s.window.swap_frame_tree(&path, &mut tree);
        }
        view.frame_input = Some(Box::new(input));
        // Puede verse distinto (`:hover`, `:active`).
        self.view.blank.changed();
        self.view.frames.insert(level.step.element, (level.step.document, view));
    }

    /// Los documentos de dentro que se estan desplazando avanzan. `true` si alguno se movio.
    pub(crate) fn advance_frame_glides(&mut self, now: Instant) -> bool {
        let mut moved = false;
        for step in self.frame_steps(View::gliding) {
            self.in_frame(step, |d| {
                let seen = d.clock.snap(now);
                moved |= !d.view.advance_glides(d.dom.doc(), seen).is_empty();
                moved |= d.advance_frame_glides(now);
            });
        }
        moved
    }

    /// Los marcos con documento en blanco cuya vista cumple `wanted`.
    pub(crate) fn frame_steps(&self, wanted: impl Fn(&View) -> bool) -> Vec<FrameStep> {
        let wanted = self.view.frames.iter().filter(|f| wanted(&f.1.1));
        wanted.map(|(n, f)| FrameStep { element: *n, document: f.0 }).collect()
    }

    /// Vuelve a la pagina, para ejecutar un script. Devuelve por donde se iba.
    pub(crate) fn surface(&mut self) -> Vec<FrameStep> {
        let path = self.levels.iter().map(|l| l.step).collect();
        while self.in_blank_frame() {
            self.rise();
        }
        path
    }

    /// Vuelve a bajar por `path` tras un script.
    pub(crate) fn sink(&mut self, path: &[FrameStep]) {
        for (i, step) in path.iter().enumerate() {
            if !self.dive(*step) {
                // Tantos sustitutos como niveles faltan: quien bajo sube los mismos.
                for step in &path[i..] {
                    let view = View::with_shape_cache(self.view.env.clone(), &self.view.shared.base(), FRAME_SHAPE_CACHE);
                    self.enter(*step, true, Box::new(view), Tree::empty(), InputState::default());
                }
                return;
            }
        }
    }

    /// Lo que se pulsa dentro de un marco le quita el foco a la pagina, como en Chrome: lo que se
    /// teclee despues no va a su campo. (El foco aun no pasa al documento de dentro.)
    pub(crate) fn blur_page(&mut self) {
        let path = self.surface();
        self.focus(None, false);
        self.sink(&path);
    }

    /// Si `hit`, lo que la prueba de impacto da en `(x, y)`, es un marco que muestra un documento
    /// en blanco: el marco, con el punto dentro de el.
    pub(crate) fn frame_under(&mut self, hit: Option<Hit>, x: f32, y: f32) -> Option<(FrameStep, f32, f32)> {
        if !self.dom.scripted() {
            return None;
        }
        let n = hit.filter(|h| !h.scrollbar)?.element;
        let frame = self.dom.doc().element(n).is_some_and(|e| e.is_html("iframe") || e.is_html("frame"));
        if !frame || self.view.blank.elsewhere.contains(&n) {
            return None;
        }
        let (cx, cy) = frame_point(&self.view, n, x, y, true)?;
        // Uno vacio que nadie ha medido ni pintado aun no tiene vista, y puede tener oyentes.
        let document = match self.view.frames.get(&n) {
            Some(c) => c.0,
            None => self.js(move |w| w.frame_for_input(n)).flatten()?,
        };
        Some((FrameStep { element: n, document }, cx, cy))
    }

    /// El punto de `(x, y)` en el documento en el que se pulso y aun no se ha soltado, aunque
    /// caiga fuera de su hueco.
    pub(crate) fn held_point(&self, x: f32, y: f32) -> Option<(FrameStep, f32, f32)> {
        let step = self.input.held?;
        let (cx, cy) = frame_point(&self.view, step.element, x, y, false)?;
        Some((step, cx, cy))
    }

    /// El raton ya no esta sobre el marco en el que estaba, si no es `next`: su documento lo ve
    /// salir.
    pub(crate) fn leave_frame(&mut self, next: Option<FrameStep>) {
        if self.input.inside == next {
            return;
        }
        let Some(step) = self.input.inside.take() else { return };
        self.in_frame(step, |d| {
            d.input.mouse = None;
            d.leave_frame(None);
            d.flush();
            d.hover_events(None, 0.0, 0.0, true);
            d.view.set_hover(d.dom.doc(), None);
        });
    }
}
