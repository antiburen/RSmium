//! Interaccion: raton, teclado, foco, enlaces, desplazamiento, seleccion, edicion, busqueda y
//! menu contextual.
//!
//! Cada gesto se ofrece primero a los scripts ([`crate::hooks::Scripting::dispatch`]); si no
//! lo cancelan, se ejecuta aqui su accion por defecto.
//!
//! La seleccion del documento es la de la ventana de scripts, en los dos sentidos: lo que hace
//! el usuario se le manda ([`Doc::push_selection`]) y lo que dejan los scripts se recoge tras
//! ejecutarlos. Escribir en `contenteditable` esta en [`crate::editable`].
//!
//! No soportado: arrastrar y soltar, desplazamiento automatico al seleccionar mas alla del
//! borde, `accesskey` y la busqueda dentro de los campos de formulario.

use crate::controls::{self, Bar, Popup};
use crate::forms::{self, Kind};
use crate::hooks::DomEvent;
use crate::host::*;
use crate::mediaui::Part;
use crate::page::Doc;
use crate::paint;
use crate::script;
use crate::selection::{self, Selection};
use crate::util::{collapse, trim, truncate};
use rsm_css::values::{AutoLength, CursorKind, Overflow, UserSelect};
use rsm_dom::{Document, Namespace, NodeId};
use rsm_editing::point::Point;
use rsm_gfx::IRect;
use rsm_layout::{Rect, TextPosition};
use rsm_url::Url;
use std::time::{Duration, Instant};

pub(crate) mod frame;

/// Desplazamiento de una muesca de rueda o de una flecha, en px CSS.
const WHEEL_STEP: f32 = 100.0;
const ARROW_STEP: f32 = 40.0;
/// Bytes de texto de una sola tecla o composicion en un editable.
const MAX_COMPOSITION: usize = 64 * 1024;

#[derive(Default)]
enum Drag {
    #[default]
    None,
    /// Seleccion de texto del documento.
    Select,
    /// Seleccion dentro de un editable: no sale de el.
    Editable(NodeId),
    /// Seleccion dentro de un campo.
    Field(NodeId),
    Range(NodeId),
    /// Barra de progreso o de volumen de un elemento multimedia.
    Media(NodeId, Part),
    /// Tirador de una barra: elemento, si es la vertical, barra y punto de agarre.
    Bar(NodeId, bool, Bar, f32),
    /// Borde entre marcos de un `<frameset>`.
    Frameset(crate::frameset::Gap),
}

/// Sin mas pasos de un gesto preciso durante este tiempo, se ajusta (`scroll-snap`).
const SNAP_IDLE: Duration = Duration::from_millis(150);

#[derive(Default)]
pub(crate) struct InputState {
    /// Posicion del raton en px CSS.
    mouse: Option<(f32, f32)>,
    /// Elemento sobre el que se pulso el boton izquierdo.
    pressed: Option<NodeId>,
    /// El que tiene la captura del puntero (`setPointerCapture`), y el que la tenia al soltar.
    pub captured: Option<NodeId>,
    pub click_captured: Option<NodeId>,
    /// Ajuste pendiente de un gesto preciso: cuando, el contenedor y donde empezo.
    pub snap_after: Option<(Instant, NodeId, (f32, f32))>,
    /// Parte de los controles de un medio sobre la que se pulso.
    media: Option<(NodeId, Part)>,
    /// El `<details>` cuyo `<summary>` del navegador se esta activando con el teclado.
    summary_key: Option<NodeId>,
    /// El medio sobre el que se abrio el ultimo menu contextual.
    pub context_media: Option<NodeId>,
    drag: Drag,
    /// El arrastre cambio la seleccion: al soltar no hay clic.
    pub dragged: bool,
    cursor: Cursor,
    link: Option<String>,
    /// Ultimo estado de edicion comunicado al anfitrion.
    pub text_input: Option<Option<IRect>>,
    /// Campo de autorrelleno anunciado al anfitrion.
    pub autofill: crate::autofill::State,
    /// Coincidencia de busqueda mostrada.
    find_id: u32,
    /// Teclas modificadoras y boton izquierdo del ultimo evento, para los de los scripts.
    pub mods: Modifiers,
    pub left: bool,
    /// Codigo virtual de la ultima tecla.
    pub vk: u16,
    /// Tecla con Ctrl que la pagina cancelo: la orden de edicion que viene detras no se hace.
    pub cancelled: Option<u16>,
    /// Elemento bajo el raton del que ya saben los scripts.
    pub over: Option<NodeId>,
    /// `movementX`/`movementY` del movimiento que se esta atendiendo.
    pub movement: (f32, f32),
    /// Ultima seleccion que la ventana y el motor tenian en comun.
    pub synced: Option<Selection>,
    /// Lo mismo del campo con el foco: (campo, bytes, hacia atras).
    pub field_synced: Option<(NodeId, std::ops::Range<usize>, bool)>,
    /// Columna que conserva el cursor al subir o bajar por un editable.
    pub goal_x: Option<f32>,
    /// El marco con documento en blanco sobre el que esta el raton.
    inside: Option<rsm_webapi::FrameStep>,
    /// Aquel en el que se pulso el boton izquierdo: recibe el raton hasta que se suelte.
    held: Option<rsm_webapi::FrameStep>,
    /// El punto del evento en curso en px del dispositivo, para el menu contextual.
    at: (i32, i32),
}

/// Control al que se refiere una etiqueta.
pub(crate) fn labeled(doc: &Document, label: NodeId) -> Option<NodeId> {
    let e = doc.element(label).filter(|e| e.is_html("label"))?;
    let control = |n: &NodeId| doc.element(*n).is_some_and(|e| ["input", "select", "textarea", "button", "meter", "progress"].iter().any(|t| e.is_html(t)));
    match e.attr("for") {
        Some(id) => doc.element_by_id(id).filter(control),
        None => doc.descendants(label).take(4096).find(control),
    }
}

fn cursor_of(k: CursorKind) -> Option<Cursor> {
    use CursorKind as K;
    Some(match k {
        K::Auto => return None,
        K::Default | K::ContextMenu | K::Alias | K::Copy | K::Cell | K::ZoomIn | K::ZoomOut => Cursor::Arrow,
        K::None => Cursor::Hidden,
        K::Help => Cursor::Help,
        K::Pointer => Cursor::Hand,
        K::Progress => Cursor::Progress,
        K::Wait => Cursor::Wait,
        K::Crosshair => Cursor::Crosshair,
        K::Text | K::VerticalText => Cursor::Text,
        K::Move | K::Grab | K::Grabbing | K::AllScroll => Cursor::Move,
        K::NoDrop | K::NotAllowed => Cursor::NotAllowed,
        K::EResize | K::WResize | K::EwResize | K::ColResize => Cursor::ResizeEW,
        K::NResize | K::SResize | K::NsResize | K::RowResize => Cursor::ResizeNS,
        K::NeResize | K::SwResize | K::NeswResize => Cursor::ResizeNESW,
        K::NwResize | K::SeResize | K::NwseResize => Cursor::ResizeNWSE,
    })
}

/// Donde queda un elemento al llevarlo a la vista (`scrollIntoView`).
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Align {
    Nearest,
    Start,
    Center,
    End,
    /// En medio si no se ve entero; si se ve, no se mueve (`scrollIntoViewIfNeeded`).
    CenterIfNeeded,
}

impl Doc {
    fn css(&self, x: i32, y: i32) -> (f32, f32) {
        let s = self.view.env.px();
        (x as f32 / s, y as f32 / s)
    }

    pub(crate) fn flush(&mut self) {
        let now = self.now();
        self.view.flush(self.dom.doc(), now);
    }

    pub(crate) fn kind(&self, n: NodeId) -> Option<Kind> {
        self.view.shared.forms.borrow().kind(n)
    }

    /// Campo de texto con el foco en el que se puede escribir.
    pub(crate) fn editing(&self) -> Option<NodeId> {
        let n = self.view.ui.focus?;
        let doc = self.dom.doc();
        (self.kind(n)?.is_text() && !forms::disabled(doc, n) && doc.attr(n, "readonly").is_none()).then_some(n)
    }

    /// Enlace que contiene a un nodo, con su destino.
    fn link_of(&self, n: NodeId) -> Option<(NodeId, Url)> {
        let doc = self.dom.doc();
        let a = std::iter::once(n).chain(doc.ancestors(n)).find(|a| {
            doc.element(*a).is_some_and(|e| {
                ((e.is_html("a") || e.is_html("area")) || (e.namespace == Namespace::Svg && e.name == *"a")) && e.attributes.iter().any(|x| x.name == *"href")
            })
        })?;
        let href = doc.element(a)?.attributes.iter().find(|x| x.name == *"href").map(|x| &*x.value)?;
        Some((a, self.join_in_doc_encoding(&self.base, trim(href))?))
    }

    fn focusable(&self, n: NodeId) -> bool {
        let doc = self.dom.doc();
        let Some(e) = doc.element(n) else { return false };
        if let Some(k) = self.kind(n) {
            return k != Kind::Hidden && !forms::disabled(doc, n);
        }
        let tab = e.attr("tabindex").and_then(|t| trim(t).parse::<i32>().ok());
        // De lo editable solo se enfoca la raiz: sus enlaces no, que ahi se escribe.
        match self.editing_host_of(n) {
            Some(h) if h == n && e.attr("contenteditable").is_some() => return true,
            Some(h) if h != n && tab.is_none() => return false,
            _ => {}
        }
        let media = (e.is_html("audio") || e.is_html("video")) && e.attr("controls").is_some();
        tab.is_some() || media || e.is_html("summary") || ((e.is_html("a") || e.is_html("area")) && e.attr("href").is_some())
    }

    /// Caja de relleno con sus barras, para localizar las barras de desplazamiento.
    fn scroll_box(&self, n: NodeId) -> Option<Rect> {
        if self.dom.doc().document_element() == Some(n) {
            let (w, h) = self.view.env.css_size();
            return Some(Rect::new(0.0, 0.0, w, h));
        }
        let r = self.view.layout.bounding_client_rect(n)?;
        Some(paint::padding_box(&*self.view.styles.style(n)?, r))
    }

    /// Elemento que desplaza `(dx, dy)` empezando por `from` y subiendo.
    fn scroller(&self, from: Option<NodeId>, dx: f32, dy: f32) -> Option<NodeId> {
        let doc = self.dom.doc();
        let root = doc.document_element()?;
        for n in from.into_iter().flat_map(|n| std::iter::once(n).chain(doc.ancestors(n))) {
            if n == root {
                break;
            }
            let Some(st) = self.view.styles.style(n) else { continue };
            let can = |o: Overflow| matches!(o, Overflow::Auto | Overflow::Scroll);
            let m = self.view.layout.scroll_metrics(n);
            let moves_y = dy != 0.0 && can(st.layout.overflow_y) && if dy > 0.0 { m.top < m.max_top - 0.5 } else { m.top > 0.5 };
            let moves_x = dx != 0.0 && can(st.layout.overflow_x) && if dx > 0.0 { m.left < m.max_left - 0.5 } else { m.left > m.min_left + 0.5 };
            if moves_x || moves_y {
                return Some(n);
            }
        }
        // El viewport solo se desplaza por el usuario si su `overflow` lo permite.
        let cut = |o: Overflow| matches!(o, Overflow::Hidden | Overflow::Clip);
        let (ox, oy) = self.view.layout.viewport_overflow();
        let (dx, dy) = (if cut(ox) { 0.0 } else { dx }, if cut(oy) { 0.0 } else { dy });
        // El de un documento de dentro, solo si aun puede moverse: si no, se desplaza quien lo
        // contiene.
        if self.in_blank_frame() {
            let m = self.view.layout.scroll_metrics(root);
            let moves_y = dy != 0.0 && if dy > 0.0 { m.top < m.max_top - 0.5 } else { m.top > 0.5 };
            let moves_x = dx != 0.0 && if dx > 0.0 { m.left < m.max_left - 0.5 } else { m.left > m.min_left + 0.5 };
            return (moves_x || moves_y).then_some(root);
        }
        (dx != 0.0 || dy != 0.0).then_some(root)
    }

    /// Desplaza lo que corresponda desde `from`; `false` si nada se puede.
    fn scroll_by(&mut self, from: Option<NodeId>, dx: f32, dy: f32, smooth: bool) -> bool {
        let Some(n) = self.scroller(from, dx, dy) else { return false };
        let now = self.now();
        let doc = self.dom.doc();
        if smooth {
            if !self.view.glide_snapped(doc, n, dx, dy, now) {
                self.view.glide_by(doc, n, dx, dy, now);
            }
        } else {
            let m = self.view.layout.scroll_metrics(n);
            self.view.stop_glide(n);
            self.view.scroll_gesture |= self.view.scroll_to(doc, n, m.left + dx, m.top + dy);
            // Un gesto preciso (panel tactil) se ajusta al parar.
            if self.view.layout.snaps(n) {
                let from = self.input.snap_after.filter(|s| s.1 == n).map_or((m.left, m.top), |s| s.2);
                self.input.snap_after = Some((now + SNAP_IDLE, n, from));
            }
        }
        true
    }

    /// Desplaza lo necesario para que un rectangulo del viewport quede a la vista.
    pub(crate) fn reveal(&mut self, n: NodeId, block: Align) {
        self.flush();
        let doc = self.dom.doc();
        let Some(root) = doc.document_element() else { return };
        let chain: Vec<NodeId> = doc.ancestors(n).filter(|a| *a != root).collect();
        for a in chain.into_iter().chain([root]) {
            let Some(port) = self.scroll_box(a) else { continue };
            let client = self.view.layout.client_rect(a);
            let mut port = Rect::new(port.x, port.y, client.w, client.h);
            let Some(mut r) = self.view.layout.bounding_client_rect(n) else { return };
            // `scroll-padding` encoge la zona util y `scroll-margin` agranda el destino.
            if let Some(st) = self.view.styles.style(a) {
                let m = &st.misc;
                let side = |v: &AutoLength, base: f32| match v {
                    AutoLength::Length(l) => l.resolve(base).max(0.0),
                    AutoLength::Auto => 0.0,
                };
                let (t, b) = (side(&m.scroll_padding_top, port.h), side(&m.scroll_padding_bottom, port.h));
                let (l, q) = (side(&m.scroll_padding_left, port.w), side(&m.scroll_padding_right, port.w));
                port = Rect::new(port.x + l, port.y + t, (port.w - l - q).max(0.0), (port.h - t - b).max(0.0));
            }
            if let Some(st) = self.view.styles.style(n) {
                let m = &st.misc;
                let (t, b, l, q) = (m.scroll_margin_top.0, m.scroll_margin_bottom.0, m.scroll_margin_left.0, m.scroll_margin_right.0);
                r = Rect::new(r.x - l, r.y - t, (r.w + l + q).max(0.0), (r.h + t + b).max(0.0));
            }
            let axis = |lo: f32, len: f32, p0: f32, plen: f32, to: Align| match to {
                Align::Start => lo - p0,
                Align::End => lo + len - (p0 + plen),
                Align::Center => lo + len / 2.0 - (p0 + plen / 2.0),
                Align::Nearest if lo >= p0 && lo + len <= p0 + plen => 0.0,
                Align::Nearest if lo < p0 || len > plen => lo - p0,
                Align::Nearest => lo + len - (p0 + plen),
                Align::CenterIfNeeded if lo >= p0 && lo + len <= p0 + plen => 0.0,
                Align::CenterIfNeeded => lo + len / 2.0 - (p0 + plen / 2.0),
            };
            let inline = if block == Align::CenterIfNeeded { block } else { Align::Nearest };
            let (dx, dy) = (axis(r.x, r.w, port.x, port.w, inline), axis(r.y, r.h, port.y, port.h, block));
            if dx != 0.0 || dy != 0.0 {
                let m = self.view.layout.scroll_metrics(a);
                let to = self.view.layout.snap_scroll(a, None, (m.left + dx, m.top + dy));
                self.view.scroll_to(doc, a, to.0, to.1);
            }
        }
    }

    pub(crate) fn focus(&mut self, n: Option<NodeId>, keyboard: bool) {
        let old = self.view.ui.focus;
        if old != n {
            self.view.popup = None;
        }
        // Con scripts, el foco y sus eventos son de la ventana; un oyente puede llevarselo.
        let n = if old != n { self.script_focus(n) } else { n };
        let visible = keyboard || n.is_some_and(|n| self.kind(n).is_some_and(Kind::is_text));
        self.view.set_focus(self.dom.doc(), n, visible);
        if old != n {
            self.show_caret();
        }
    }

    pub(crate) fn show_caret(&mut self) {
        self.view.ui.caret_on = true;
        self.caret_at = self.now() + Duration::from_millis(530);
        self.view.canvas.stale = true;
    }

    // --- Raton ---

    /// Recalcula lo que hay bajo el raton tras un desplazamiento o un cambio de layout.
    pub(crate) fn rehover(&mut self, host: &mut dyn Host) {
        if let Some((x, y)) = self.input.mouse {
            // Lo pulsado dentro de un marco sigue siendo de su documento.
            if let Some((step, cx, cy)) = self.held_point(x, y)
                && self.in_frame(step, |d| d.hover(host, cx, cy))
            {
                return;
            }
            self.hover(host, x, y);
        }
    }

    /// Los eventos de moverse el raton sobre `hit`; con el puntero capturado, sobre quien lo tiene.
    fn move_events(&mut self, hit: Option<NodeId>, x: f32, y: f32) {
        let step = DomEvent::Mouse { kind: "pointermove", x, y, button: 0, clicks: 0 };
        let captured = self.capture(script::trusted(&step, self.input.mods, self.input.left), false);
        self.hover_events(captured.or(hit), x, y, true);
    }

    fn hover(&mut self, host: &mut dyn Host, x: f32, y: f32) {
        // Con el puntero bloqueado no hay nada "bajo el raton".
        if self.view.ui.pointer_lock.is_some() {
            return;
        }
        self.flush();
        let mut hit = self.view.hit_test(self.dom.doc(), x, y);
        // Con el puntero capturado por la pagina, o algo suyo pulsado, lo de dentro de un marco no
        // se entera.
        let dragging = self.input.left && self.input.pressed.is_some();
        let free = self.view.popup.is_none() && self.input.captured.is_none() && !dragging;
        let mut inner = if free { self.frame_under(hit, x, y) } else { None };
        self.leave_frame(inner.map(|i| i.0));
        if self.dom.scripted() && self.view.popup.is_none() {
            match inner {
                // Dentro de un marco la pagina ve que entro en el `<iframe>`, no moverse.
                Some(_) => self.hover_events(hit.map(|h| h.element), x, y, false),
                // En un documento de dentro, fuera de el (algo suyo sigue pulsado) lo oye su raiz.
                None => {
                    let outside = self.dom.doc().document_element().filter(|_| self.in_blank_frame());
                    self.move_events(hit.map(|h| h.element).or(outside), x, y);
                }
            }
            // Los oyentes pudieron cambiar lo que hay bajo el raton.
            self.flush();
            hit = self.view.hit_test(self.dom.doc(), x, y);
            if free {
                inner = self.frame_under(hit, x, y);
                self.leave_frame(inner.map(|i| i.0));
            }
        }
        self.media_hover(hit.map(|h| h.element));
        let doc = self.dom.doc();
        let over_popup = self.view.popup.as_ref().and_then(|p| controls::popup_row(&self.view, doc, p, x, y));
        if let (Some(row), Some(p)) = (over_popup, &mut self.view.popup) {
            if row.is_some() && p.hover != row {
                p.hover = row;
                self.view.canvas.stale = true;
            }
            return self.set_cursor(host, Cursor::Arrow, None);
        }
        self.view.set_hover(doc, hit.map(|h| h.element));
        if let Some((step, cx, cy)) = inner {
            self.input.inside = Some(step);
            // El cursor y el enlace los pone el documento de dentro.
            if self.in_frame(step, |d| {
                d.input.mouse = Some((cx, cy));
                d.hover(host, cx, cy);
            }) {
                return;
            }
        }
        let doc = self.dom.doc();
        let Some(h) = hit else { return self.set_cursor(host, Cursor::Arrow, None) };
        let link = self.link_of(h.element).map(|l| l.1);
        let st = self.view.styles.style(h.element);
        let own = st.as_ref().and_then(|s| cursor_of(s.inherited.cursor.kind));
        let text = doc.get(h.node).is_some_and(|n| n.as_text().is_some()) && st.as_ref().is_some_and(|s| s.misc.user_select != UserSelect::None);
        let cursor = if h.scrollbar || (self.kind(h.element) == Some(Kind::Area) && controls::on_field_bar(&self.view, doc, h.element, x, y)) {
            Cursor::Arrow
        } else if let Some(g) = self.frameset_gap(h.element, x, y) {
            g.cursor()
        } else {
            own.unwrap_or(if link.is_some() {
                Cursor::Hand
            } else if text {
                Cursor::Text
            } else {
                Cursor::Arrow
            })
        };
        self.set_cursor(host, cursor, link.filter(|_| !h.scrollbar).map(Url::into_string));
    }

    fn set_cursor(&mut self, host: &mut dyn Host, c: Cursor, link: Option<String>) {
        if self.input.cursor != c {
            self.input.cursor = c;
            host.set_cursor(c);
        }
        if self.input.link != link {
            host.set_hover_link(link.as_deref().map(|l| truncate(l, 2048)));
            self.input.link = link;
        }
    }

    pub(crate) fn handle_input(&mut self, host: &mut dyn Host, event: &InputEvent) {
        if matches!(event, InputEvent::MouseDown { .. } | InputEvent::KeyDown { .. } | InputEvent::SystemMediaKey { .. }) {
            // Gesto del usuario: a partir de aqui la pagina puede reproducir con sonido.
            self.view.shared.media.borrow_mut().activated = true;
        }
        match event {
            InputEvent::MouseMove { mods, left, .. } | InputEvent::MouseMotion { mods, left, .. } => (self.input.mods, self.input.left) = (*mods, *left),
            InputEvent::MouseDown { mods, button, .. } => (self.input.mods, self.input.left) = (*mods, *button == MouseButton::Left || self.input.left),
            InputEvent::MouseUp { mods, button, .. } => (self.input.mods, self.input.left) = (*mods, self.input.left && *button != MouseButton::Left),
            InputEvent::Wheel { mods, .. } => self.input.mods = *mods,
            InputEvent::KeyDown { mods, vk, .. } | InputEvent::KeyUp { mods, vk, .. } | InputEvent::SystemMediaKey { mods, vk, .. } => {
                (self.input.mods, self.input.vk) = (*mods, *vk)
            }
            _ => {}
        }
        if let Some(target) = self.view.ui.pointer_lock
            && self.locked_input(host, target, event)
        {
            return;
        }
        match event {
            InputEvent::MouseMove { x, y, left, .. } => {
                self.input.at = (*x, *y);
                let (x, y) = self.css(*x, *y);
                self.mouse_moved(host, x, y, *left);
            }
            InputEvent::MouseMotion { .. } => {}
            InputEvent::MouseLeave => {
                self.input.mouse = None;
                if matches!(self.input.drag, Drag::None) && self.input.held.is_none() {
                    self.leave_frame(None);
                    self.hover_events(self.input.captured, 0.0, 0.0, true);
                    self.view.set_hover(self.dom.doc(), None);
                    self.set_cursor(host, Cursor::Arrow, None);
                }
            }
            InputEvent::MouseDown { button, x, y, clicks, mods } => {
                self.input.at = (*x, *y);
                let (x, y) = self.css(*x, *y);
                self.mouse_down(host, *button, x, y, *clicks, *mods);
            }
            InputEvent::MouseUp { button, x, y, mods } => {
                self.input.at = (*x, *y);
                let (x, y) = self.css(*x, *y);
                self.mouse_up(host, *button, x, y, *mods);
            }
            InputEvent::Wheel { x, y, dx, dy, precise, mods } => {
                let (x, y) = self.css(*x, *y);
                self.wheel(host, x, y, *dx, *dy, *precise, *mods);
                self.rehover(host);
            }
            InputEvent::KeyDown { key, mods, .. } => self.key(host, *key, *mods, false),
            InputEvent::SystemMediaKey { key, mods, .. } => self.key(host, *key, *mods, true),
            InputEvent::KeyUp { key, vk, .. } => {
                self.input.cancelled = None;
                let target = self.view.ui.focus.or(self.dom.doc().document_element());
                if let Some(t) = target {
                    self.dispatch(t, DomEvent::Key { kind: "keyup", key: *key, vk: *vk });
                }
            }
            InputEvent::Text(t) => self.type_text(t),
            InputEvent::ImePreedit { text, cursor } => {
                if let Some(n) = self.editing() {
                    if let Some(c) = self.view.shared.forms.borrow_mut().get_mut(n) {
                        c.edit.set_preedit(truncate(text, 4096), *cursor);
                    }
                    self.after_edit(n, false);
                } else if self.editing_root().is_some() {
                    self.user_compose(truncate(text, 4096).to_string(), false);
                }
            }
            InputEvent::ImeCommit(t) => {
                if let Some(n) = self.editing() {
                    if let Some(c) = self.view.shared.forms.borrow_mut().get_mut(n) {
                        c.edit.cancel_preedit();
                    }
                    self.insert(n, t);
                } else if self.editing_root().is_some() {
                    self.user_compose(truncate(t, MAX_COMPOSITION).to_string(), true);
                }
            }
            InputEvent::ImeEnd => {
                if let Some(n) = self.editing() {
                    if let Some(c) = self.view.shared.forms.borrow_mut().get_mut(n) {
                        c.edit.cancel_preedit();
                    }
                    self.after_edit(n, false);
                } else if self.editing_root().is_some() {
                    self.user_compose(String::new(), true);
                }
            }
            InputEvent::Focus(on) => {
                self.view.env.window_behind = !on;
                self.view.ui.window_focus = self.view.env.has_focus();
                self.show_caret();
                if !on {
                    self.view.popup = None;
                    self.view.set_active(self.dom.doc(), None);
                }
            }
        }
        self.push_selection();
        self.push_field_selection();
    }

    fn mouse_moved(&mut self, host: &mut dyn Host, x: f32, y: f32, left: bool) {
        self.input.movement = self.input.mouse.map_or((0.0, 0.0), |m| (x - m.0, y - m.1));
        self.input.mouse = Some((x, y));
        if !left {
            self.input.held = None;
        }
        // Lo que se pulso dentro de un marco sigue recibiendo el raton hasta que se suelte.
        if let Some((step, cx, cy)) = self.held_point(x, y)
            && self.in_frame(step, |d| d.mouse_moved(host, cx, cy, true))
        {
            self.input.movement = (0.0, 0.0);
            return;
        }
        if left && !matches!(self.input.drag, Drag::None) {
            // La pagina tambien ve moverse el raton mientras arrastra texto o un control.
            if matches!(self.input.drag, Drag::Select | Drag::Field(_) | Drag::Editable(_) | Drag::Range(_)) && self.dom.scripted() {
                self.flush();
                let hit = self.view.hit_test(self.dom.doc(), x, y).map(|h| h.element);
                self.move_events(hit, x, y);
            }
            self.drag(x, y);
        } else {
            self.hover(host, x, y);
        }
        self.input.movement = (0.0, 0.0);
    }

    fn mouse_down(&mut self, host: &mut dyn Host, button: MouseButton, x: f32, y: f32, clicks: u8, mods: Modifiers) {
        self.input.cancelled = None;
        self.input.mouse = Some((x, y));
        self.hover(host, x, y);
        // Una lista desplegada de la pagina se queda con el clic, tambien sobre un marco.
        if self.view.popup.is_none()
            && let hit = self.view.hit_test(self.dom.doc(), x, y)
            && let Some((step, cx, cy)) = self.frame_under(hit, x, y)
        {
            if button == MouseButton::Left {
                (self.input.held, self.input.pressed, self.input.drag) = (Some(step), None, Drag::None);
            }
            if self.in_frame(step, |d| d.mouse_down(host, button, cx, cy, clicks, mods)) {
                return;
            }
        }
        match button {
            MouseButton::Left => self.press(x, y, clicks, mods),
            MouseButton::Right => self.context_menu(host, x, y),
            _ => {}
        }
    }

    fn mouse_up(&mut self, host: &mut dyn Host, button: MouseButton, x: f32, y: f32, mods: Modifiers) {
        // A quien se pulso le llega el soltar; sin pulsacion, a lo que haya debajo.
        let into = if button == MouseButton::Left && self.input.held.is_some() {
            let held = self.held_point(x, y);
            self.input.held = None;
            held
        } else if self.input.pressed.is_none() && matches!(self.input.drag, Drag::None) {
            let hit = self.view.hit_test(self.dom.doc(), x, y);
            self.frame_under(hit, x, y)
        } else {
            None
        };
        if !into.is_some_and(|(step, cx, cy)| self.in_frame(step, |d| d.mouse_up(host, button, cx, cy, mods))) {
            self.release(host, button, x, y, mods);
        }
        self.hover(host, x, y);
    }

    /// Con el puntero bloqueado el raton no mira lo que hay debajo: todo va a `target`, con las
    /// coordenadas de cuando se bloqueo. `false` si `event` no es del raton.
    fn locked_input(&mut self, host: &mut dyn Host, target: NodeId, event: &InputEvent) -> bool {
        let (x, y) = self.input.mouse.unwrap_or_default();
        let index = |b: &MouseButton| match b {
            MouseButton::Left => Some(0),
            MouseButton::Middle => Some(1),
            MouseButton::Right => Some(2),
            MouseButton::Other => None,
        };
        match event {
            InputEvent::MouseMotion { dx, dy, .. } => {
                self.input.movement = self.css(*dx, *dy);
                self.dispatch(target, DomEvent::Mouse { kind: "mousemove", x, y, button: 0, clicks: 0 });
                self.input.movement = (0.0, 0.0);
            }
            InputEvent::MouseDown { button, clicks, .. } => {
                let Some(button) = index(button) else { return true };
                self.input.pressed = Some(target);
                self.dispatch(target, DomEvent::Mouse { kind: "mousedown", x, y, button, clicks: *clicks });
            }
            InputEvent::MouseUp { button, mods, .. } => {
                let Some(button) = index(button) else { return true };
                self.dispatch(target, DomEvent::Mouse { kind: "mouseup", x, y, button, clicks: 1 });
                if self.input.pressed.take() != Some(target) {
                    return true;
                }
                if button == 2 {
                    self.dispatch(target, DomEvent::Mouse { kind: "contextmenu", x, y, button, clicks: 1 });
                }
                let kind = if button == 0 { "click" } else { "auxclick" };
                if self.dispatch(target, DomEvent::Mouse { kind, x, y, button, clicks: 1 }) && button == 0 {
                    self.activate(host, target, *mods, false);
                }
            }
            InputEvent::Wheel { dx, dy, precise, mods, .. } => {
                self.wheel(host, x, y, *dx, *dy, *precise, *mods);
            }
            InputEvent::MouseMove { .. } | InputEvent::MouseLeave => {}
            _ => return false,
        }
        true
    }

    fn press(&mut self, x: f32, y: f32, clicks: u8, mods: Modifiers) {
        self.view.bubble = None;
        self.view.canvas.stale = true;
        self.input.dragged = false;
        self.input.drag = Drag::None;
        let doc = self.dom.doc();
        // Una lista desplegada se queda con el clic.
        if let Some(p) = self.view.popup.take() {
            if let Some(Some(row)) = controls::popup_row(&self.view, doc, &p, x, y) {
                self.choose(p.node, vec![row]);
            }
            self.input.pressed = None;
            return;
        }
        let hit = self.view.hit_test(self.dom.doc(), x, y);
        self.input.media = self.media_at(hit.filter(|h| !h.scrollbar).map(|h| h.element), x, y);
        self.close_captions_menus(self.input.media.map(|m| m.0));
        if let Some((n, part @ (Part::Track | Part::Volume))) = self.input.media {
            self.input.drag = Drag::Media(n, part);
            self.media_drag(n, part, x);
        }
        let Some(h) = hit else { return };
        if h.scrollbar {
            self.input.pressed = None;
            self.press_bar(h.element, x, y);
            return;
        }
        if let Some(g) = self.frameset_gap(h.element, x, y) {
            self.input.pressed = None;
            self.input.drag = Drag::Frameset(g);
            return;
        }
        self.input.pressed = Some(h.element);
        if !self.dispatch(h.element, DomEvent::Mouse { kind: "mousedown", x, y, button: 0, clicks }) {
            return;
        }
        let doc = self.dom.doc();
        self.view.set_active(doc, Some(h.element));
        // Dentro de un marco aun no hay foco, seleccion ni controles.
        if self.in_blank_frame() {
            return self.blur_page();
        }
        // El foco va al primer ancestro que lo admite; una etiqueta lo cede a su control.
        let chain: Vec<NodeId> = std::iter::once(h.element).chain(doc.ancestors(h.element)).collect();
        // El `<summary>` que pone el navegador enfoca su `<details>`; el resto de este, no.
        let summary = (h.part == rsm_layout::Part::Summary).then_some(h.element);
        let target = chain.iter().copied().find(|n| self.focusable(*n) || (summary == Some(*n) && self.bare_details(*n)));
        let label = chain.iter().copied().find_map(|n| labeled(doc, n));
        self.focus(target, false);
        if self.input.media.is_some() {
            return;
        }
        let doc = self.dom.doc();
        let Some(n) = target.filter(|n| *n == h.element || self.kind(*n).is_some()) else {
            if label.is_none() {
                self.start_selection(x, y, h.node, h.element, clicks, mods);
            }
            return;
        };
        match self.kind(n) {
            Some(k) if k.is_text() => {
                let Some((content, st)) = controls::content_box(&self.view, n) else { return };
                let Some(f) = controls::field(&self.view, doc, n, content, &st) else { return };
                if let Some((track, thumb)) = controls::field_bar(&f, &st)
                    && track.contains(x, y)
                {
                    if let Some(b) = thumb {
                        if y >= b.thumb.y && y < b.thumb.bottom() {
                            self.input.drag = Drag::Bar(n, true, b, y - b.thumb.y);
                        } else {
                            let page = track.h * 0.875 * if y < b.thumb.y { -1.0 } else { 1.0 };
                            controls::scroll_field(&mut self.view, self.dom.doc(), n, (f.scroll.0, f.scroll.1 + page));
                        }
                    }
                    return;
                }
                let at = f.hit(x, y);
                if let Some(c) = self.view.shared.forms.borrow_mut().get_mut(n) {
                    match clicks {
                        2 => {
                            let w = c.edit.word_at(at);
                            c.edit.select(w);
                        }
                        3.. => {
                            let l = f.line_range(at);
                            c.edit.select(l);
                        }
                        _ => c.edit.move_to(at, mods.shift),
                    }
                }
                // Para los scripts, la seleccion del documento queda delante del campo.
                self.view.selection = Point::before(self.dom.doc(), n).map(Selection::caret);
                self.input.drag = Drag::Field(n);
                self.show_caret();
            }
            Some(Kind::Range) => {
                self.input.drag = Drag::Range(n);
                self.drag(x, y);
            }
            Some(Kind::Select) if !forms::disabled(doc, n) => {
                if forms::rows(doc, n) > 1 {
                    self.pick_list_row(n, y, mods);
                } else {
                    let list = forms::choices(doc, n);
                    let on = self.view.shared.forms.borrow().selected(doc, n, &list).first().copied();
                    self.view.popup = Some(Popup { node: n, hover: on, top: on.unwrap_or(0).saturating_sub(controls::POPUP_PAGE - 1) });
                }
            }
            Some(_) => {}
            None => self.start_selection(x, y, h.node, h.element, clicks, mods),
        }
    }

    fn pick_list_row(&mut self, n: NodeId, y: f32, mods: Modifiers) {
        let doc = self.dom.doc();
        let Some((content, st)) = controls::content_box(&self.view, n) else { return };
        let list = forms::choices(doc, n);
        let row = content.h / forms::rows(doc, n).max(1) as f32;
        let top = self.view.shared.forms.borrow().get(n).map_or(0.0, |c| c.scroll.1);
        let _ = st;
        let i = ((y - content.y + top) / row.max(1.0)).floor().max(0.0) as usize;
        if list.get(i).is_none_or(|c| c.disabled) {
            return;
        }
        let mut picked = self.view.shared.forms.borrow().selected(doc, n, &list);
        if doc.attr(n, "multiple").is_some() && mods.ctrl {
            match picked.iter().position(|p| *p == i) {
                Some(at) => {
                    picked.remove(at);
                }
                None => picked.push(i),
            }
        } else {
            picked = vec![i];
        }
        self.choose(n, picked);
    }

    fn choose(&mut self, n: NodeId, picked: Vec<usize>) {
        let doc = self.dom.doc();
        let list = forms::choices(doc, n);
        let old = self.view.shared.forms.borrow().selected(doc, n, &list);
        if old == picked {
            return;
        }
        self.view.shared.forms.borrow_mut().choose(doc, n, picked);
        self.view.control_changed(doc, n);
        for c in &list {
            self.view.control_changed(doc, c.node);
        }
        self.view.content_resized(doc, n);
        self.dispatch(n, DomEvent::Simple("input"));
        self.dispatch(n, DomEvent::Simple("change"));
    }

    fn press_bar(&mut self, n: NodeId, x: f32, y: f32) {
        let Some(rect) = self.scroll_box(n) else { return };
        let now = self.now();
        let (v, h) = controls::bars(&self.view, n, rect);
        let doc = self.dom.doc();
        for (bar, vertical) in [(v, true), (h, false)] {
            let Some(b) = bar.filter(|b| b.track.contains(x, y)) else { continue };
            let (at, lo, len) = if vertical { (y, b.thumb.y, b.thumb.h) } else { (x, b.thumb.x, b.thumb.w) };
            if at >= lo && at < lo + len {
                self.view.stop_glide(n);
                self.input.drag = Drag::Bar(n, vertical, b, at - lo);
            } else {
                // Fuera del tirador: una pagina hacia ese lado.
                let client = self.view.layout.client_rect(n);
                let page = if vertical { client.h } else { client.w } * 0.875 * if at < lo { -1.0 } else { 1.0 };
                let (dx, dy) = if vertical { (0.0, page) } else { (page, 0.0) };
                if !self.view.glide_snapped(doc, n, dx, dy, now) {
                    self.view.glide_by(doc, n, dx, dy, now);
                }
            }
        }
    }

    /// Empieza una seleccion: en un editable o en el texto de la pagina.
    fn start_selection(&mut self, x: f32, y: f32, node: NodeId, element: NodeId, clicks: u8, mods: Modifiers) {
        if !mods.shift && !self.dispatch(node, DomEvent::Simple("selectstart")) {
            return;
        }
        self.flush();
        if let Some(root) = self.editing_host_of(element)
            && self.editable_press(root, Some(element), x, y, clicks, mods)
        {
            self.input.drag = if clicks > 1 { Drag::None } else { Drag::Editable(root) };
            return;
        }
        let doc = self.dom.doc();
        let Some(p) = self.view.layout.position_at(doc, x, y) else {
            self.view.selection = None;
            return;
        };
        let parent = doc.get(p.node).and_then(|n| n.parent());
        if parent.and_then(|e| self.view.styles.style(e)).is_some_and(|s| s.misc.user_select == UserSelect::None) {
            return;
        }
        let text = doc.get(p.node).and_then(|n| n.as_text()).unwrap_or("");
        let at = |byte: usize| Point::text(doc, p.node, byte);
        self.view.selection = match (clicks, self.view.selection) {
            (2, _) => {
                let w = crate::edit::word_range(text, p.offset);
                Some(Selection { anchor: at(w.start), focus: at(w.end) })
            }
            (3.., _) => Some(Selection { anchor: at(0), focus: at(text.len()) }),
            (_, Some(s)) if mods.shift => Some(Selection { focus: at(p.offset), ..s }),
            _ => Some(Selection::caret(at(p.offset))),
        };
        self.input.dragged = clicks > 1;
        self.input.drag = if clicks > 1 { Drag::None } else { Drag::Select };
    }

    /// Se esta tirando del pulgar de una barra.
    pub(crate) fn dragging_bar(&self) -> bool {
        matches!(self.input.drag, Drag::Bar(..))
    }

    fn drag(&mut self, x: f32, y: f32) {
        if let Drag::Frameset(g) = &self.input.drag {
            let g = g.clone();
            return self.frameset_drag(&g, x, y);
        }
        if let Drag::Editable(root) = self.input.drag {
            return self.editable_drag(root, x, y);
        }
        let doc = self.dom.doc();
        match self.input.drag {
            Drag::None | Drag::Frameset(_) | Drag::Editable(_) => {}
            Drag::Select => {
                if let (Some(p), Some(s)) = (self.view.layout.position_at(doc, x, y), self.view.selection)
                    && let p = Point::from_position(doc, p)
                    && p != s.focus
                {
                    self.view.selection = Some(Selection { focus: p, ..s });
                    self.input.dragged = true;
                    self.view.canvas.stale = true;
                }
            }
            Drag::Field(n) => {
                let Some((content, st)) = controls::content_box(&self.view, n) else { return };
                let Some(f) = controls::field(&self.view, doc, n, content, &st) else { return };
                let at = f.hit(x, y);
                if let Some(c) = self.view.shared.forms.borrow_mut().get_mut(n) {
                    c.edit.move_to(at, true);
                }
                self.after_edit(n, false);
            }
            Drag::Range(n) => {
                let Some(r) = self.view.layout.bounding_client_rect(n) else { return };
                let (min, max) = forms::range_limits(doc, n);
                let k = f64::from(((x - r.x - 8.0) / (r.w - 16.0).max(1.0)).clamp(0.0, 1.0));
                if self.view.shared.forms.borrow_mut().set_range(doc, n, min + (max - min) * k) {
                    self.view.canvas.stale = true;
                    self.dispatch(n, DomEvent::Simple("input"));
                }
            }
            Drag::Media(n, part) => self.media_drag(n, part, x),
            Drag::Bar(n, _, bar, grab) if self.kind(n) == Some(Kind::Area) => {
                let left = self.view.shared.forms.borrow().get(n).map_or(0.0, |c| c.scroll.0);
                controls::scroll_field(&mut self.view, doc, n, (left, (y - grab - bar.track.y) * bar.ratio));
            }
            Drag::Bar(n, vertical, bar, grab) => {
                let m = self.view.layout.scroll_metrics(n);
                let (at, lo) = if vertical { (y, bar.track.y) } else { (x, bar.track.x) };
                let to = (at - grab - lo) * bar.ratio;
                if vertical {
                    self.view.scroll_to(doc, n, m.left, to);
                } else {
                    self.view.scroll_to(doc, n, to + m.min_left, m.top);
                }
            }
        }
    }

    fn release(&mut self, host: &mut dyn Host, button: MouseButton, x: f32, y: f32, mods: Modifiers) {
        let doc = self.dom.doc();
        let under = self.view.hit_test(self.dom.doc(), x, y);
        // Lo pulsado en un documento de dentro y soltado fuera de el lo oye su raiz. Arrastrar
        // una barra no da sucesos.
        let outside = under.is_none() && self.in_blank_frame() && !matches!(self.input.drag, Drag::Bar(..));
        let outside = doc.document_element().filter(|_| outside);
        let hit = under.filter(|h| !h.scrollbar).map(|h| h.element);
        match button {
            MouseButton::Left => {
                self.view.set_active(doc, None);
                let range = match self.input.drag {
                    Drag::Range(n) => Some(n),
                    _ => None,
                };
                let was_range = range.is_some();
                let media = self.input.media.take().filter(|m| self.media_at(hit, x, y) == Some(*m));
                if let Drag::Bar(n, ..) = self.input.drag {
                    let now = self.now();
                    self.view.settle_snap(self.dom.doc(), n, None, now);
                }
                self.input.drag = Drag::None;
                let pressed = self.input.pressed.take();
                let selected = self.input.dragged && self.view.selection.is_some_and(|s| !s.is_empty());
                if self.view.selection.is_some_and(|s| s.is_empty()) && !self.input.dragged {
                    // Un clic sin arrastre deja el cursor, no una seleccion.
                    self.view.canvas.stale = true;
                }
                // Hay clic si se suelta sobre lo que se pulso o sobre algo que lo contiene.
                let target = match (pressed, hit) {
                    (Some(p), Some(h)) if p == h => Some(h),
                    (Some(p), Some(h)) => doc.ancestors(p).find(|a| *a == h).or_else(|| doc.ancestors(h).find(|a| *a == p)),
                    _ => None,
                };
                if let Some(n) = range {
                    self.dispatch(n, DomEvent::Simple("change"));
                }
                self.input.click_captured = None;
                if let Some(h) = hit.or(self.input.captured).or(outside) {
                    self.dispatch(h, DomEvent::Mouse { kind: "mouseup", x, y, button: 0, clicks: 1 });
                }
                let target = self.input.click_captured.take().or(target);
                if let Some(t) = target.filter(|_| !selected && !was_range)
                    && self.dispatch(t, DomEvent::Mouse { kind: "click", x, y, button: 0, clicks: 1 })
                {
                    self.activate(host, t, mods, false);
                }
                if let Some((n, part)) = media {
                    self.media_click(host, n, part);
                }
            }
            MouseButton::Middle => {
                if let Some(t) = hit
                    && self.dispatch(t, DomEvent::Mouse { kind: "auxclick", x, y, button: 1, clicks: 1 })
                    && let Some((a, url)) = self.link_of(t)
                {
                    self.follow(host, a, url, Disposition::BackgroundTab, None);
                }
            }
            _ => {}
        }
    }

    /// Un `<details>` sin `<summary>`, al que el navegador pone uno.
    fn bare_details(&self, n: NodeId) -> bool {
        let doc = self.dom.doc();
        let is = |n: NodeId, name: &str| doc.element(n).is_some_and(|e| e.is_html(name));
        is(n, "details") && !doc.children(n).any(|c| is(c, "summary"))
    }

    /// El clic va al `<summary>` que el navegador pone a ese `<details>`: por el raton o el teclado.
    pub(crate) fn on_default_summary(&self, details: NodeId) -> bool {
        if let Some(key) = self.input.summary_key {
            return key == details;
        }
        let Some((x, y)) = self.input.mouse else { return false };
        self.view.hit_test(self.dom.doc(), x, y).is_some_and(|h| h.element == details && h.part == rsm_layout::Part::Summary)
    }

    /// Abre o cierra un `<details>` sin scripts (con ellos, la ventana ya cambio el atributo).
    fn toggle_details(&mut self, details: NodeId) {
        let old = self.dom.doc().attr(details, "open").map(str::to_string);
        let Some(d) = self.dom.plain_mut() else { return };
        match old {
            Some(_) => d.remove_attr(details, "open"),
            None => d.set_attr(details, "open", ""),
        }
        self.view.attribute_changed(self.dom.doc(), details, "open", old.as_deref());
        self.dispatch(details, DomEvent::Simple("toggle"));
    }

    /// Accion por defecto de un clic (o de Intro o Espacio) sobre un elemento.
    fn activate(&mut self, host: &mut dyn Host, target: NodeId, mods: Modifiers, keyboard: bool) {
        let doc = self.dom.doc();
        let chain: Vec<NodeId> = std::iter::once(target).chain(doc.ancestors(target)).collect();
        for n in chain {
            let doc = self.dom.doc();
            let Some(e) = doc.element(n) else { continue };
            if let Some(k) = self.kind(n) {
                if forms::disabled(doc, n) {
                    return;
                }
                match k {
                    Kind::Check => {
                        let on = !self.view.shared.forms.borrow().checked(doc, n);
                        self.set_checked(n, on);
                    }
                    Kind::Radio => self.set_checked(n, true),
                    Kind::Submit | Kind::ImageButton => {
                        if let Some(f) = forms::owner(doc, n) {
                            self.submit(host, f, Some(n));
                        }
                    }
                    Kind::Reset => {
                        if let Some(f) = forms::owner(doc, n)
                            && self.dispatch(f, DomEvent::Simple("reset"))
                        {
                            let doc = self.dom.doc();
                            let all = self.view.shared.forms.borrow_mut().reset(doc, f);
                            for c in all {
                                self.view.control_changed(doc, c);
                                self.view.content_resized(doc, c);
                            }
                        }
                    }
                    _ => {}
                }
                return;
            }
            if let Some(c) = labeled(doc, n) {
                // La etiqueta traslada el clic a su control.
                if !doc.ancestors(target).chain([target]).any(|a| a == c) {
                    if self.kind(c).is_some_and(|k| !matches!(k, Kind::Check | Kind::Radio)) || keyboard {
                        self.focus(Some(c), keyboard);
                    }
                    if self.dispatch(c, DomEvent::Mouse { kind: "click", x: 0.0, y: 0.0, button: 0, clicks: 1 }) {
                        self.activate(host, c, mods, keyboard);
                    }
                }
                return;
            }
            // Con scripts no se llega aqui: lo hace `dispatch`.
            if e.is_html("details") && (!keyboard || self.input.summary_key.is_some()) && self.on_default_summary(n) {
                self.toggle_details(n);
                return;
            }
            if e.is_html("summary") {
                let parent = doc.get(n).and_then(|x| x.parent()).filter(|p| doc.element(*p).is_some_and(|e| e.is_html("details")));
                let first = parent.is_some_and(|p| doc.children(p).find(|c| doc.element(*c).is_some_and(|e| e.is_html("summary"))) == Some(n));
                if let Some(p) = parent.filter(|_| first) {
                    self.toggle_details(p);
                    return;
                }
            }
            if let Some((a, url)) = self.link_of(n).filter(|l| l.0 == n && self.editing_host_of(l.0).is_none()) {
                let target = doc.attr(a, "target").or(self.default_target.as_deref()).map(str::to_string);
                let blank = target.as_deref().is_some_and(|t| trim(t).eq_ignore_ascii_case("_blank"));
                let d = if mods.ctrl {
                    Disposition::BackgroundTab
                } else if mods.shift {
                    Disposition::NewWindow
                } else if blank {
                    Disposition::ForegroundTab
                } else {
                    Disposition::CurrentTab
                };
                return self.follow(host, a, url, d, target.as_deref());
            }
        }
    }

    fn set_checked(&mut self, n: NodeId, on: bool) {
        let doc = self.dom.doc();
        let changed = self.view.shared.forms.borrow_mut().check(doc, n, on);
        if changed.is_empty() {
            return;
        }
        for c in &changed {
            self.view.control_changed(doc, *c);
        }
        self.dispatch(n, DomEvent::Simple("input"));
        self.dispatch(n, DomEvent::Simple("change"));
    }

    fn follow(&mut self, host: &mut dyn Host, link: NodeId, url: Url, disposition: Disposition, target: Option<&str>) {
        // Lo de dentro de un marco (aqui llega con el boton central) lo pide su documento, para
        // que salga con sus reglas.
        if self.in_blank_frame() {
            let Some(q) = self.dom.script().map(|s| s.q.clone()) else { return };
            let before = q.borrow().blank_navigations.len();
            let u = url.into_string();
            self.js(move |w| w.open_link(&u, link));
            // Solo la que acaba de pedirse, si se pidio alguna: la abre el usuario.
            if disposition == Disposition::BackgroundTab
                && let Some(n) = q.borrow_mut().blank_navigations.get_mut(before)
            {
                (n.background, n.request.user_gesture) = (true, true);
            }
            return;
        }
        if !matches!(url.scheme(), "http" | "https") {
            if url.scheme() != "javascript" {
                host.warn("enlace con un esquema no soportado", url.scheme());
            }
            return;
        }
        self.view.set_visited(self.dom.doc(), link);
        let same = url.without_fragment().as_str() == self.url.without_fragment().as_str();
        if same && url.fragment().is_some() && disposition == Disposition::CurrentTab {
            if self.dom.scripted() {
                // Por la ventana, para que cambien `location` y llegue `hashchange`.
                let u = url.as_str().to_string();
                self.js(move |w| w.fragment_navigated(&u, link));
                if url == self.url {
                    // El mismo fragmento otra vez: no hay entrada nueva, pero si desplazamiento.
                    self.go_to_fragment(&url);
                }
                return;
            }
            if url != self.url {
                let update = rsm_webapi::HistoryUpdate { url: url.as_str().into(), scroll: true, ..Default::default() };
                self.note_same_document(host, &update);
                self.url = url.clone();
            }
            self.go_to_fragment(&url);
            return;
        }
        // `navigate`: la pagina puede cancelarlo o hacerlo ella.
        if disposition == Disposition::CurrentTab && own_target(target) && self.dom.scripted() {
            let u = url.as_str().to_string();
            if self.js(move |w| w.navigating(&u, link, None)) == Some(false) {
                return;
            }
        }
        let referrer_policy = self.navigation_policy(Some(link));
        let opener = self.keeps_opener(Some(link), target.unwrap_or_default());
        self.go(
            host,
            target,
            NavigationRequest {
                referrer_policy,
                opener,
                url: url.into_string(),
                method: "GET",
                body: None,
                content_type: None,
                disposition,
                user_gesture: true,
                replace: false,
                form: false,
            },
        );
    }

    /// Marca y muestra el destino del fragmento de `url`.
    pub(crate) fn go_to_fragment(&mut self, url: &Url) {
        self.flush();
        let doc = self.dom.doc();
        let Some(root) = doc.document_element() else { return };
        let raw = url.fragment().unwrap_or("");
        let name = rsm_url::percent::percent_decode_str(raw);
        let by = |id: &str| {
            doc.element_by_id(id)
                .or_else(|| doc.descendants(doc.root()).find(|n| doc.element(*n).is_some_and(|e| e.is_html("a") && e.attr("name") == Some(id))))
        };
        let target = if raw.is_empty() { None } else { by(raw).or_else(|| by(&name)) };
        self.view.set_target(doc, target);
        match target {
            Some(t) => {
                self.view.stop_glide(root);
                self.reveal(t, Align::Start);
            }
            None if raw.is_empty() || raw.eq_ignore_ascii_case("top") => {
                self.view.stop_glide(root);
                self.view.scroll_to(doc, root, 0.0, 0.0);
            }
            None => {}
        }
    }

    fn submit(&mut self, host: &mut dyn Host, form: NodeId, submitter: Option<NodeId>) {
        let doc = self.dom.doc();
        let skip = doc.attr(form, "novalidate").is_some() || submitter.is_some_and(|s| doc.attr(s, "formnovalidate").is_some());
        if !skip {
            let bad = self.view.shared.forms.borrow_mut().check_form(doc, form);
            if let Some((n, why)) = bad {
                let all: Vec<NodeId> = doc.descendants(form).collect();
                for c in all {
                    if self.kind(c).is_some() {
                        self.view.control_changed(self.dom.doc(), c);
                    }
                }
                self.focus(Some(n), true);
                self.reveal(n, Align::Nearest);
                self.view.bubble = Some((n, why));
                self.view.canvas.stale = true;
                return;
            }
        }
        // Con scripts envia la ventana, como al pulsar el boton: ella tiene lo que anadan.
        if self.dom.scripted() {
            self.js(move |w| w.submit_implicitly(form, submitter));
            return;
        }
        if !self.dispatch(form, DomEvent::Simple("submit")) {
            return;
        }
        let encoding = self.doc_encoding();
        let doc = self.dom.doc();
        // Separador impredecible sin criptografia propia: las claves del `HashMap` del sistema.
        let seed = {
            use std::hash::{BuildHasher, Hasher};
            let mut h = std::collections::hash_map::RandomState::new().build_hasher();
            h.write_usize(doc.len());
            h.finish()
        };
        let boundary = format!("----RSmiumFormBoundary{seed:016x}");
        let Some(s) = self.view.shared.forms.borrow().submission_encoded(doc, &self.base, form, submitter, &boundary, encoding) else { return };
        if !Url::parse(&s.url).is_ok_and(|u| matches!(u.scheme(), "http" | "https")) {
            return;
        }
        if self.view.env.forms_blocked {
            return host.warn("envio de formulario bloqueado: documento aislado sin allow-forms", "");
        }
        // CSP `form-action` (sin respaldo de `default-src`), tambien sin JS: negada, no se envia.
        if Url::parse(&s.url).is_ok_and(|u| !self.csp_allows(host, "form-action", crate::page::FORM_ACTION, &u, "")) {
            return;
        }
        self.report_submission(host, form);
        let target = s.target.clone().or(self.default_target.clone());
        if own_target(target.as_deref()) && self.dom.scripted() {
            let (u, post) = (s.url.clone(), (s.method == "POST").then_some(submitter));
            if self.js(move |w| w.navigating(&u, form, post)) == Some(false) {
                return;
            }
        }
        let blank = target.as_deref().is_some_and(|t| trim(t).eq_ignore_ascii_case("_blank"));
        let req = NavigationRequest {
            referrer_policy: self.navigation_policy(Some(form)),
            opener: self.keeps_opener(Some(form), target.as_deref().unwrap_or_default()),
            url: s.url,
            method: s.method,
            body: s.body,
            content_type: s.content_type,
            disposition: if blank { Disposition::ForegroundTab } else { Disposition::CurrentTab },
            user_gesture: true,
            replace: false,
            form: true,
        };
        self.go(host, target.as_deref(), req);
    }

    fn wheel_event(&mut self, x: f32, y: f32, dx: f32, dy: f32, hit: Option<NodeId>) -> bool {
        match hit.or(self.dom.doc().document_element()) {
            Some(t) => self.dispatch(t, DomEvent::Wheel { x, y, dx, dy }),
            None => true,
        }
    }

    /// La rueda ya la atendio el compositor: solo falta que la vean los scripts.
    pub(crate) fn wheel_seen(&mut self, event: &InputEvent) {
        let InputEvent::Wheel { x, y, dx, dy, mods, .. } = event else { return };
        self.input.mods = *mods;
        if self.dom.script().is_some_and(|s| s.window.listens_to(&["wheel", "mousewheel"])) {
            let (x, y) = self.css(*x, *y);
            self.wheel_notify(x, y, -dx * WHEEL_STEP, -dy * WHEEL_STEP);
        } else if !self.view.frames.is_empty() {
            // Puede escucharla el documento de un marco.
            let (x, y) = self.css(*x, *y);
            self.wheel_notify(x, y, -dx * WHEEL_STEP, -dy * WHEEL_STEP);
        }
    }

    /// El aviso de la rueda en `(x, y)`, en el documento que haya ahi.
    fn wheel_notify(&mut self, x: f32, y: f32, dx: f32, dy: f32) {
        self.flush();
        let hit = self.view.hit_test(self.dom.doc(), x, y);
        if let Some((step, cx, cy)) = self.frame_under(hit, x, y)
            && self.in_frame(step, |d| d.wheel_notify(cx, cy, dx, dy))
        {
            return;
        }
        self.wheel_event(x, y, dx, dy, hit.map(|h| h.element));
    }

    #[allow(clippy::too_many_arguments)]
    /// `false` si nada de este documento ni de los de dentro la uso.
    fn wheel(&mut self, host: &mut dyn Host, x: f32, y: f32, dx: f32, dy: f32, precise: bool, mods: Modifiers) -> bool {
        // Sobre un marco con documento en blanco la rueda es de ese documento; lo que no use
        // desplaza a quien lo contiene, desde el marco y sin otro aviso.
        let mut unused = None;
        if self.view.popup.is_none() && self.view.ui.pointer_lock.is_none() {
            let hit = self.view.hit_test(self.dom.doc(), x, y);
            if let Some((step, cx, cy)) = self.frame_under(hit, x, y) {
                let mut used = false;
                if self.in_frame(step, |d| used = d.wheel(host, cx, cy, dx, dy, precise, mods)) {
                    // Un oyente pudo quitar el marco: entonces no queda nada que desplazar.
                    if used || !self.dom.doc().is_connected(step.element) {
                        return true;
                    }
                    unused = Some(step.element);
                }
            }
        }
        let notches = dy;
        let (mut dx, mut dy) = (-dx * WHEEL_STEP, -dy * WHEEL_STEP);
        if mods.ctrl {
            // Zoom: la pagina lo ve antes y puede quedarselo; el paso lo da el navegador.
            let hit = self.view.ui.pointer_lock.or_else(|| self.view.hit_test(self.dom.doc(), x, y).map(|h| h.element));
            if self.wheel_event(x, y, dx, dy, hit) && !precise && notches != 0.0 {
                host.wheel_zoom(notches > 0.0);
            }
            return true;
        }
        if mods.shift && dx == 0.0 {
            (dx, dy) = (dy, 0.0);
        }
        if let Some(frame) = unused {
            return self.scroll_by(Some(frame), dx, dy, !precise);
        }
        let doc = self.dom.doc();
        if let Some(p) = &mut self.view.popup {
            let n = forms::choices(doc, p.node).len();
            let max = n.saturating_sub(controls::POPUP_PAGE);
            p.top = (p.top as i64 + if dy > 0.0 { 3 } else { -3 }).clamp(0, max as i64) as usize;
            self.view.canvas.stale = true;
            return true;
        }
        let hit = self.view.ui.pointer_lock.or_else(|| self.view.hit_test(self.dom.doc(), x, y).map(|h| h.element));
        if !self.wheel_event(x, y, dx, dy, hit) {
            return true;
        }
        let doc = self.dom.doc();
        // Un area de texto o una lista desplazan su propio contenido.
        if let Some(n) = hit.filter(|n| self.kind(*n) == Some(Kind::Area))
            && controls::wheel_field(&mut self.view, doc, n, dx, dy)
        {
            return true;
        }
        if let Some(n) = hit.filter(|n| self.kind(*n) == Some(Kind::Select))
            && let Some((content, _)) = controls::content_box(&self.view, n)
        {
            let rows = forms::rows(doc, n).max(1) as f32;
            let max = (forms::choices(doc, n).len() as f32 - rows).max(0.0) * content.h / rows;
            let moved = self.view.shared.forms.borrow_mut().get_mut(n).is_some_and(|c| {
                let to = (c.scroll.1 + dy * 0.4).clamp(0.0, max);
                std::mem::replace(&mut c.scroll.1, to) != to
            });
            if moved {
                self.view.box_scrolled(doc, n);
                return true;
            }
        }
        self.scroll_by(hit, dx, dy, !precise)
    }

    fn context_menu(&mut self, host: &mut dyn Host, x: f32, y: f32) {
        let Some(h) = self.view.hit_test(self.dom.doc(), x, y) else { return };
        if !self.dispatch(h.element, DomEvent::Mouse { kind: "contextmenu", x, y, button: 2, clicks: 1 }) {
            return;
        }
        let doc2 = self.dom.doc();
        let s = self.view.env.px();
        let link = self.link_of(h.element).filter(|l| matches!(l.1.scheme(), "http" | "https"));
        let image = std::iter::once(h.element)
            .chain(doc2.ancestors(h.element))
            .take(4)
            .find_map(|n| self.view.shared.nodes.borrow().get(&n).map(|i| i.key.to_string()));
        let field = Some(h.element).filter(|n| self.kind(*n).is_some_and(Kind::is_text));
        let media = self.media_context(h.element);
        let doc2 = self.dom.doc();
        let mut menu = ContextMenu {
            x: (x * s) as i32,
            y: (y * s) as i32,
            link_text: link.as_ref().map(|l| truncate(&collapse(&doc2.text_content(l.0)), 1024).to_string()).unwrap_or_default(),
            link_url: link.map(|l| l.1.into_string()),
            // El `poster` de un video no hace de el una imagen.
            image_url: image.filter(|u| media.is_none() && (!u.starts_with("data:") || u.len() < 65_536)),
            selection: truncate(&self.selected_text(), 65_536).to_string(),
            editable: false,
            flags: EditFlags { select_all: true, ..EditFlags::default() },
            media,
        };
        // El menu de dentro de un marco no edita todavia; se abre donde esta el raton en la pagina.
        if self.in_blank_frame() {
            (menu.x, menu.y) = self.input.at;
            menu.flags = EditFlags::default();
            return host.context_menu(menu);
        }
        if let Some(n) = field {
            let forms = self.view.shared.forms.borrow();
            if let Some(c) = forms.get(n) {
                let writable = !forms::disabled(doc2, n) && doc2.attr(n, "readonly").is_none();
                let sel = !c.edit.selection().is_empty();
                let visible = c.kind != Kind::Password;
                menu.editable = writable;
                menu.selection = if visible { truncate(c.edit.selected(), 65_536).to_string() } else { String::new() };
                menu.flags = EditFlags {
                    undo: writable && c.edit.can_undo(),
                    redo: writable && c.edit.can_redo(),
                    cut: writable && sel && visible,
                    copy: sel && visible,
                    paste: writable,
                    delete: writable && sel,
                    select_all: true,
                };
            }
        } else if let Some(root) = self.editing_host_of(h.element) {
            // Sin seleccion, el boton derecho pone el cursor donde se pulsa.
            if self.editing_root() != Some(root) || self.view.selection.is_none_or(|s| s.is_empty()) {
                self.focus(Some(root), false);
                self.editable_press(root, Some(h.element), x, y, 1, Modifiers::default());
                self.push_selection();
            }
            let sel = self.view.selection.is_some_and(|s| !s.is_empty());
            menu.editable = true;
            menu.selection = truncate(&self.selected_text(), 65_536).to_string();
            menu.flags = EditFlags { undo: true, redo: true, cut: sel, copy: sel, paste: true, delete: sel, select_all: true };
        } else {
            menu.flags.copy = !menu.selection.is_empty();
        }
        host.context_menu(menu);
    }

    // --- Teclado ---

    /// `delivered`: es una tecla multimedia cuya accion ya entrega el sistema.
    fn key(&mut self, host: &mut dyn Host, key: Key, mods: Modifiers, delivered: bool) {
        self.view.bubble = None;
        self.input.cancelled = None;
        let doc = self.dom.doc();
        let focus = self.view.ui.focus;
        if let Some(t) = focus.or(doc.document_element())
            && !self.dispatch(t, DomEvent::Key { kind: "keydown", key, vk: self.input.vk })
        {
            // Copiar, pegar, deshacer...: el navegador manda la orden detras de la tecla.
            if mods.ctrl && !mods.alt {
                self.input.cancelled = Some(self.input.vk);
            }
            return;
        }
        if (0xB0..=0xB3).contains(&self.input.vk) && (delivered || self.hardware_media_key(host, self.input.vk)) {
            return;
        }
        let doc = self.dom.doc();
        if let Some(p) = &mut self.view.popup {
            let list = forms::choices(doc, p.node);
            let step = |from: Option<usize>, down: bool| {
                let mut i = from.map_or(0, |i| i as i64 + if down { 1 } else { -1 });
                while (0..list.len() as i64).contains(&i) && list[i as usize].disabled {
                    i += if down { 1 } else { -1 };
                }
                (0..list.len() as i64).contains(&i).then_some(i as usize).or(from)
            };
            match key {
                Key::Up | Key::Down => {
                    p.hover = step(p.hover, key == Key::Down);
                    if let Some(h) = p.hover {
                        p.top = p.top.clamp(h.saturating_sub(controls::POPUP_PAGE - 1), h);
                    }
                }
                Key::Enter | Key::Space | Key::Tab => {
                    let (n, row) = (p.node, p.hover);
                    self.view.popup = None;
                    if let Some(r) = row {
                        self.choose(n, vec![r]);
                    }
                }
                _ => self.view.popup = None,
            }
            self.view.canvas.stale = true;
            return;
        }
        if key == Key::Tab && !mods.ctrl && !mods.alt {
            self.close_captions_menus(None);
            return self.tab(!mods.shift);
        }
        if !mods.ctrl && !mods.alt && !mods.meta && self.editing().is_none() && self.editing_root().is_none() && self.media_key(host, key, self.input.vk) {
            return;
        }
        if self.editable_key(key, mods) {
            return;
        }
        if let Some(n) = focus {
            if self.editing() == Some(n) && self.edit_key(host, n, key, mods) {
                return;
            }
            let doc = self.dom.doc();
            let kind = self.kind(n);
            match (kind, key) {
                (Some(Kind::Check), Key::Space)
                | (Some(Kind::Radio), Key::Space)
                | (Some(Kind::Submit | Kind::Reset | Kind::Button | Kind::ImageButton), Key::Space | Key::Enter) => {
                    if self.dispatch(n, DomEvent::Mouse { kind: "click", x: 0.0, y: 0.0, button: 0, clicks: 1 }) {
                        self.activate(host, n, mods, true);
                    }
                    return;
                }
                (Some(Kind::Check | Kind::Radio | Kind::Text | Kind::Password), Key::Enter) => {
                    if let Some(f) = forms::owner(doc, n) {
                        let (button, go) = self.view.shared.forms.borrow().default_button(doc, f);
                        if go {
                            self.submit(host, f, button);
                        }
                    }
                    return;
                }
                (Some(Kind::Radio), Key::Up | Key::Down | Key::Left | Key::Right) => {
                    let group: Vec<NodeId> = self.view.shared.forms.borrow().group(doc, n).into_iter().filter(|o| !forms::disabled(doc, *o)).collect();
                    if let Some(at) = group.iter().position(|o| *o == n) {
                        let next = if matches!(key, Key::Down | Key::Right) { (at + 1) % group.len() } else { (at + group.len() - 1) % group.len() };
                        self.focus(Some(group[next]), true);
                        self.set_checked(group[next], true);
                    }
                    return;
                }
                (Some(Kind::Select), Key::Up | Key::Down) => {
                    let list = forms::choices(doc, n);
                    let on = self.view.shared.forms.borrow().selected(doc, n, &list).first().copied();
                    let mut i = on.map_or(0, |i| i as i64 + if key == Key::Down { 1 } else { -1 });
                    while (0..list.len() as i64).contains(&i) && list[i as usize].disabled {
                        i += if key == Key::Down { 1 } else { -1 };
                    }
                    if (0..list.len() as i64).contains(&i) {
                        self.choose(n, vec![i as usize]);
                    }
                    return;
                }
                (Some(Kind::Select), Key::Space | Key::Enter | Key::F4) if forms::rows(doc, n) == 1 => {
                    let list = forms::choices(doc, n);
                    let on = self.view.shared.forms.borrow().selected(doc, n, &list).first().copied();
                    self.view.popup = Some(Popup { node: n, hover: on, top: on.unwrap_or(0).saturating_sub(controls::POPUP_PAGE - 1) });
                    self.view.canvas.stale = true;
                    return;
                }
                (Some(Kind::Range), Key::Left | Key::Right | Key::Up | Key::Down) => {
                    let (min, max) = forms::range_limits(doc, n);
                    let step = doc.attr(n, "step").and_then(|s| s.trim().parse::<f64>().ok()).filter(|s| *s > 0.0).unwrap_or((max - min) / 100.0);
                    let v = self.view.shared.forms.borrow().range_value(doc, n) + if matches!(key, Key::Right | Key::Up) { step } else { -step };
                    if self.view.shared.forms.borrow_mut().set_range(doc, n, v) {
                        self.view.canvas.stale = true;
                        self.dispatch(n, DomEvent::Simple("input"));
                        self.dispatch(n, DomEvent::Simple("change"));
                    }
                    return;
                }
                (None, Key::Enter) | (None, Key::Space)
                    if doc.element(n).is_some_and(|e| e.is_html("summary")) || self.bare_details(n) || (key == Key::Enter && self.link_of(n).is_some()) =>
                {
                    self.input.summary_key = self.bare_details(n).then_some(n);
                    if self.dispatch(n, DomEvent::Mouse { kind: "click", x: 0.0, y: 0.0, button: 0, clicks: 1 }) {
                        self.activate(host, n, mods, true);
                    }
                    self.input.summary_key = None;
                    return;
                }
                _ => {}
            }
            if self.editing() == Some(n) {
                return;
            }
        }
        // Mayus y las flechas mueven el extremo de la seleccion de la pagina.
        if mods.shift
            && matches!(key, Key::Left | Key::Right | Key::Up | Key::Down | Key::Home | Key::End)
            && let Some(s) = self.view.selection
        {
            let doc = self.dom.doc();
            if let Some(body) = doc.descendants(doc.root()).take(64).find(|n| doc.element(*n).is_some_and(|e| e.is_html("body"))) {
                return self.editable_move(body, s, key, mods);
            }
        }
        if mods.alt || mods.ctrl && !matches!(key, Key::Home | Key::End) {
            return;
        }
        let (_, vh) = self.view.env.css_size();
        let page = (vh * 0.875).max(ARROW_STEP);
        let now = self.now();
        let doc = self.dom.doc();
        let Some(root) = doc.document_element() else { return };
        let from = focus.or(self.view.ui.hover.first().copied());
        match key {
            Key::Down => _ = self.scroll_by(from, 0.0, ARROW_STEP, true),
            Key::Up => _ = self.scroll_by(from, 0.0, -ARROW_STEP, true),
            Key::Right => _ = self.scroll_by(from, ARROW_STEP, 0.0, true),
            Key::Left => _ = self.scroll_by(from, -ARROW_STEP, 0.0, true),
            Key::PageDown => _ = self.scroll_by(from, 0.0, page, true),
            Key::PageUp => _ = self.scroll_by(from, 0.0, -page, true),
            Key::Space => _ = self.scroll_by(from, 0.0, if mods.shift { -page } else { page }, true),
            Key::Home | Key::End if !matches!(self.view.layout.viewport_overflow().1, Overflow::Hidden | Overflow::Clip) => {
                let m = self.view.layout.scroll_metrics(root);
                let to = if key == Key::Home { 0.0 } else { m.max_top };
                self.view.glide_to(doc, root, m.left, to, now, Duration::from_millis(250));
            }
            Key::Escape if self.editing_root().is_none() && self.view.selection.take().is_some() => self.view.canvas.stale = true,
            _ => {}
        }
    }

    /// Lleva el foco al elemento siguiente o anterior en el orden de tabulacion.
    fn tab(&mut self, forward: bool) {
        self.flush();
        let doc = self.dom.doc();
        let index = |n: NodeId| doc.attr(n, "tabindex").and_then(|t| trim(t).parse::<i32>().ok()).unwrap_or(0);
        let mut order: Vec<(i32, usize, NodeId)> = Vec::new();
        for (i, n) in doc.descendants(doc.root()).enumerate() {
            if doc.element(n).is_none() || !(self.focusable(n) || self.bare_details(n)) || index(n) < 0 {
                continue;
            }
            // De cada grupo de botones de opcion solo se visita el marcado.
            if self.kind(n) == Some(Kind::Radio) {
                let forms = self.view.shared.forms.borrow();
                let group = forms.group(doc, n);
                let on = group.iter().copied().find(|o| forms.checked(doc, *o));
                if on.or(group.first().copied()) != Some(n) && Some(n) != self.view.ui.focus {
                    continue;
                }
            }
            let visible = self.view.styles.style(n).is_some_and(|s| s.inherited.visibility == rsm_css::values::Visibility::Visible)
                && self.view.layout.bounding_client_rect(n).is_some();
            if visible {
                let t = index(n);
                order.push((if t > 0 { t } else { i32::MAX }, i, n));
            }
        }
        order.sort_unstable();
        if order.is_empty() {
            return;
        }
        let at = self.view.ui.focus.and_then(|f| order.iter().position(|o| o.2 == f));
        let next = match (at, forward) {
            (Some(i), true) => (i + 1) % order.len(),
            (Some(i), false) => (i + order.len() - 1) % order.len(),
            (None, true) => 0,
            (None, false) => order.len() - 1,
        };
        let n = order[next].2;
        self.focus(Some(n), true);
        if self.kind(n).is_some_and(|k| matches!(k, Kind::Text | Kind::Password))
            && let Some(c) = self.view.shared.forms.borrow_mut().get_mut(n)
        {
            c.edit.select_all();
        }
        // En un editable la ventana ya puso el cursor.
        if self.kind(n).is_some_and(Kind::is_text) {
            self.view.selection = Point::before(self.dom.doc(), n).map(Selection::caret);
        } else if self.editing_host_of(n) != Some(n) {
            self.view.selection = None;
        }
        self.reveal(n, Align::Nearest);
    }

    // --- Edicion ---

    /// Tecla en un campo de texto. `false` si no la usa.
    fn edit_key(&mut self, host: &mut dyn Host, n: NodeId, key: Key, mods: Modifiers) -> bool {
        let doc = self.dom.doc();
        let area = self.kind(n) == Some(Kind::Area);
        let Some((content, st)) = controls::content_box(&self.view, n) else { return false };
        let Some(f) = controls::field(&self.view, doc, n, content, &st) else { return false };
        let mut changed = false;
        {
            let mut forms = self.view.shared.forms.borrow_mut();
            let Some(c) = forms.get_mut(n) else { return false };
            let e = &mut c.edit;
            let (shift, word) = (mods.shift, mods.ctrl);
            match key {
                Key::Left => e.left(shift, word),
                Key::Right => e.right(shift, word),
                Key::Home | Key::End => {
                    let l = if word { 0..e.text().len() } else { f.line_range(e.caret) };
                    e.move_to(if key == Key::Home { l.start } else { l.end }, shift);
                }
                Key::Up | Key::Down if area => {
                    let x = e.goal_x.unwrap_or_else(|| f.caret(e.caret).x);
                    let to = f.vertical(e.caret, x, key == Key::Down).unwrap_or(if key == Key::Down { e.text().len() } else { 0 });
                    e.move_to(to, shift);
                    e.goal_x = Some(x);
                }
                Key::Up => e.move_to(0, shift),
                Key::Down => e.move_to(usize::MAX, shift),
                Key::PageUp | Key::PageDown if area => {
                    let x = f.caret(e.caret).x;
                    let mut at = e.caret;
                    for _ in 0..((content.h / f.text.line_height) as usize).max(1) {
                        match f.vertical(at, x, key == Key::PageDown) {
                            Some(p) => at = p,
                            None => break,
                        }
                    }
                    e.move_to(at, shift);
                }
                Key::Backspace => changed = e.backspace(word),
                Key::Delete => changed = e.delete(word),
                Key::Enter if area => {}
                _ => return false,
            }
        }
        if key == Key::Enter {
            self.insert(n, "\n");
            return true;
        }
        let _ = host;
        self.after_edit(n, changed);
        true
    }

    fn type_text(&mut self, text: &str) {
        let field = self.editing();
        let Some(n) = field.or_else(|| self.view.ui.focus.filter(|_| self.editing_root().is_some()).or_else(|| self.editing_root())) else {
            return;
        };
        let clean: String = text.chars().filter(|c| !c.is_control()).collect();
        // Cada caracter se anuncia con `keypress`; si lo cancelan, no se escribe.
        let mut it = clean.chars();
        if let (Some(c), None) = (it.next(), it.next())
            && !self.dispatch(n, DomEvent::KeyPress(c))
        {
            return;
        }
        if clean.is_empty() {
            return;
        }
        if field.is_some() {
            if self.editing() == Some(n) {
                self.insert(n, &clean);
            }
        } else if self.editing_root().is_some() {
            self.user_edit("insertText", Some(truncate(&clean, MAX_COMPOSITION).to_string()), None, None);
        }
    }

    fn insert(&mut self, n: NodeId, text: &str) {
        self.insert_as(n, text, "insertText");
    }

    /// Como [`Doc::insert`], con el `inputType` de los eventos.
    pub(crate) fn insert_as(&mut self, n: NodeId, text: &str, input_type: &'static str) {
        if !self.dispatch(n, DomEvent::BeforeInput(text.to_string(), input_type)) {
            return;
        }
        let doc = self.dom.doc();
        let single = self.kind(n) != Some(Kind::Area);
        let text = if single { text.replace(['\r', '\n'], " ") } else { text.replace("\r\n", "\n").replace('\r', "\n") };
        let max = forms::max_length(doc, n);
        let changed = self.view.shared.forms.borrow_mut().get_mut(n).is_some_and(|c| c.edit.insert(&text, max));
        let event = if input_type == "insertText" { DomEvent::Simple("input") } else { DomEvent::Input(input_type) };
        self.after_edit_as(n, changed, event);
    }

    /// Tras mover el cursor o cambiar el texto de un campo.
    fn after_edit(&mut self, n: NodeId, changed: bool) {
        self.after_edit_as(n, changed, DomEvent::Simple("input"));
    }

    /// Como [`Doc::after_edit`], avisando del cambio con `event`.
    pub(crate) fn after_edit_as(&mut self, n: NodeId, changed: bool, event: DomEvent) {
        let doc = self.dom.doc();
        if changed {
            self.view.shared.forms.borrow_mut().edited(doc, n);
            self.view.control_changed(doc, n);
        }
        if let Some((content, st)) = controls::content_box(&self.view, n)
            && let Some(f) = controls::field(&self.view, doc, n, content, &st)
        {
            let moved = self.view.shared.forms.borrow_mut().get_mut(n).is_some_and(|c| {
                let to = f.reveal(c.edit.caret);
                std::mem::replace(&mut c.scroll, to) != to
            });
            if moved {
                self.view.box_scrolled(doc, n);
            }
        }
        self.show_caret();
        if changed {
            self.dispatch(n, event);
        }
    }

    pub(crate) fn selected_text(&self) -> String {
        let doc = self.dom.doc();
        if let Some(n) = self.view.ui.focus
            && let Some(c) = self.view.shared.forms.borrow().get(n).filter(|c| c.kind.is_text())
        {
            return if c.kind == Kind::Password { String::new() } else { c.edit.selected().to_string() };
        }
        self.view.selection.map_or(String::new(), |s| s.text(doc, &self.view.styles))
    }

    pub(crate) fn edit(&mut self, host: &mut dyn Host, command: EditCommand, command_id: u32, data: Option<&Clipboard>) {
        // La pagina cancelo la tecla que pedia esta orden. Las ordenes de un menu llegan tras
        // una pulsacion del raton, que lo olvida.
        let keys: &[u8] = match command {
            EditCommand::Copy => b"C",
            EditCommand::Cut => b"X",
            EditCommand::Paste => b"V",
            EditCommand::SelectAll => b"A",
            EditCommand::Undo => b"Z",
            EditCommand::Redo => b"YZ",
            EditCommand::Delete | EditCommand::Unselect => b"",
        };
        if self.input.cancelled.is_some_and(|vk| keys.iter().any(|k| u16::from(*k) == vk)) {
            self.input.cancelled = None;
            return;
        }
        let field = self.view.ui.focus.filter(|n| self.kind(*n).is_some_and(Kind::is_text));
        let writable = self.editing();
        let editable = self.editing_root();
        match command {
            EditCommand::Copy | EditCommand::Cut | EditCommand::Paste => self.clipboard_command(host, command, command_id, data),
            EditCommand::Delete => {
                if let Some(n) = writable {
                    let changed = self.view.shared.forms.borrow_mut().get_mut(n).is_some_and(|c| !c.edit.selection().is_empty() && c.edit.delete(false));
                    self.after_edit(n, changed);
                } else if let (Some(_), Some(s)) = (editable, self.view.selection)
                    && !s.is_empty()
                {
                    let target = s.ordered(self.dom.doc());
                    self.user_edit("deleteContentBackward", None, None, Some(target));
                }
            }
            EditCommand::Undo | EditCommand::Redo => {
                if let Some(n) = writable {
                    let changed = self
                        .view
                        .shared
                        .forms
                        .borrow_mut()
                        .get_mut(n)
                        .is_some_and(|c| if command == EditCommand::Undo { c.edit.undo() } else { c.edit.redo() });
                    self.after_edit(n, changed);
                } else if editable.is_some() {
                    self.user_edit(if command == EditCommand::Undo { "historyUndo" } else { "historyRedo" }, None, None, None);
                }
            }
            EditCommand::SelectAll => match field {
                Some(n) => {
                    if let Some(c) = self.view.shared.forms.borrow_mut().get_mut(n) {
                        c.edit.select_all();
                    }
                    self.view.canvas.stale = true;
                }
                None => {
                    let target = editable.or_else(|| self.dom.doc().document_element());
                    if target.is_some_and(|t| !self.dispatch(t, DomEvent::Simple("selectstart"))) {
                        return;
                    }
                    match editable {
                        Some(root) => self.editable_select_all(root),
                        None => {
                            let doc = self.dom.doc();
                            let (a, z) = (selection::edge(doc, &self.view.styles, false), selection::edge(doc, &self.view.styles, true));
                            self.view.selection =
                                a.zip(z).map(|(a, z)| Selection { anchor: Point::from_position(doc, a), focus: Point::from_position(doc, z) });
                            self.view.canvas.stale = true;
                        }
                    }
                }
            },
            EditCommand::Unselect => {
                self.view.selection = None;
                self.view.canvas.stale = true;
            }
        }
        self.push_selection();
        self.push_field_selection();
    }

    // --- Busqueda ---

    pub(crate) fn find(&mut self, host: &mut dyn Host, id: u32, text: &str, forward: bool, case: bool, next: bool) {
        self.flush();
        let doc = self.dom.doc();
        self.input.find_id = id;
        let fresh = !next || !self.view.find.same(text, case);
        if fresh {
            let v = &mut *self.view;
            v.find.search(doc, &v.styles, text, case);
            // Empieza por la primera coincidencia a la vista o por debajo.
            let first = (0..self.view.find.count().min(2000)).find(|i| {
                let r = self.view.find.get(*i).and_then(|m| m.first()).and_then(|(n, r)| self.view.layout.range_rects(*n, r.clone()).into_iter().next());
                r.is_some_and(|r| r.bottom() > 0.0)
            });
            self.view.find.active = (self.view.find.count() > 0).then(|| first.unwrap_or(0));
        } else if let Some(a) = self.view.find.active {
            let n = self.view.find.count();
            self.view.find.active = Some(if forward { (a + 1) % n } else { (a + n - 1) % n });
        }
        self.view.canvas.stale = true;
        if let Some((node, range)) = self.view.find.active.and_then(|a| self.view.find.get(a)).and_then(|m| m.first().cloned()) {
            self.reveal_text(node, range.start);
        }
        host.find_result(id, self.view.find.count() as u32, self.view.find.active.map_or(0, |a| a as u32 + 1));
    }

    fn reveal_text(&mut self, node: NodeId, offset: usize) {
        let doc = self.dom.doc();
        if let Some(parent) = doc.get(node).and_then(|n| n.parent()) {
            // Primero los contenedores con desplazamiento propio; despues, el documento.
            let shown = self.view.layout.caret_rect(TextPosition { node, offset });
            let (_, vh) = self.view.env.css_size();
            if shown.is_none_or(|r| r.y < 0.0 || r.bottom() > vh) {
                self.reveal(parent, Align::Nearest);
            }
        }
        let doc = self.dom.doc();
        let Some(root) = doc.document_element() else { return };
        let (_, vh) = self.view.env.css_size();
        if let Some(r) = self.view.layout.caret_rect(TextPosition { node, offset })
            && (r.y < 0.0 || r.bottom() > vh)
        {
            let m = self.view.layout.scroll_metrics(root);
            self.view.stop_glide(root);
            self.view.scroll_to(doc, root, m.left, m.top + r.y - vh / 3.0);
        }
    }

    pub(crate) fn stop_find(&mut self, action: StopFind) {
        if action != StopFind::Clear
            && let Some(m) = self.view.find.active.and_then(|a| self.view.find.get(a))
            && let (Some(a), Some(z)) = (m.first(), m.last())
        {
            let doc = self.dom.doc();
            self.view.selection = Some(Selection { anchor: Point::text(doc, a.0, a.1.start), focus: Point::text(doc, z.0, z.1.end) });
        }
        self.view.find.clear();
        self.view.canvas.stale = true;
        self.push_selection();
    }
}

/// El destino es la propia ventana (`navigate` es de la ventana que navega).
fn own_target(target: Option<&str>) -> bool {
    target.is_none_or(|t| t.is_empty() || t.eq_ignore_ascii_case("_self"))
}
