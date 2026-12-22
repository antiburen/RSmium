//! El portapapeles de una pagina: lo que viaja entre los scripts (imagen en PNG) y el anfitrion
//! (pixeles BGRA sin premultiplicar), y las ordenes Copiar, Cortar y Pegar del usuario con sus
//! eventos.

use crate::forms::Kind;
use crate::hooks::DomEvent;
use crate::host::{EditCommand, Host};
use crate::limits::{MAX_CLIPBOARD_PIXELS, MAX_CLIPBOARD_SIDE, MAX_CLIPBOARD_TEXT, MAX_FIELD};
use crate::page::Doc;
use crate::util::truncate;
use rsm_css::values::{Display, UserSelect};
use rsm_dom::NodeId;
use rsm_webapi as w;
use std::collections::HashSet;

/// Contenido del portapapeles.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Clipboard {
    pub text: Option<String>,
    pub html: Option<String>,
    pub image: Option<ClipboardImage>,
}

/// Imagen del portapapeles: `width * height * 4` bytes BGRA sin premultiplicar.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ClipboardImage {
    pub width: u32,
    pub height: u32,
    pub bgra: Vec<u8>,
}

/// Como acaba una peticion de `navigator.clipboard`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum ClipboardOutcome {
    /// Hecho; al leer, con lo que habia.
    Ok(Clipboard),
    /// El usuario no lo permite.
    Blocked,
    /// No se dan las condiciones (contexto, politica de permisos o gesto).
    NotAllowed,
    NotFocused,
    Failed,
}

/// Lo que un script quiere hacer con el portapapeles, hasta que se entrega al anfitrion.
pub(crate) enum ClipboardOp {
    /// (peticion de `navigator.clipboard`, o 0 si no espera respuesta; contenido).
    Write(u32, Clipboard),
    /// (peticion; si hace falta la imagen).
    Read(u32, bool),
}

impl ClipboardOp {
    pub fn bytes(&self) -> usize {
        match self {
            ClipboardOp::Write(_, c) => {
                c.text.as_ref().map_or(0, String::len) + c.html.as_ref().map_or(0, String::len) + c.image.as_ref().map_or(0, |i| i.bgra.len())
            }
            ClipboardOp::Read(..) => 0,
        }
    }
}

fn fits(text: Option<&String>, html: Option<&String>) -> bool {
    text.map_or(0, String::len) + html.map_or(0, String::len) <= MAX_CLIPBOARD_TEXT
}

/// Lo que escribe un script; `None` si pasa de los limites o el PNG no se puede leer.
pub(crate) fn from_web(d: w::ClipboardData) -> Option<Clipboard> {
    if !fits(d.text.as_ref(), d.html.as_ref()) {
        return None;
    }
    let image = match d.png {
        Some(png) => Some(decode(&png)?),
        None => None,
    };
    Some(Clipboard { text: d.text, html: d.html, image })
}

fn decode(png: &[u8]) -> Option<ClipboardImage> {
    if rsm_image::detect(png) != Some(rsm_image::Format::Png) {
        return None;
    }
    let limits = rsm_image::Limits { max_pixels: (MAX_CLIPBOARD_PIXELS / 4) as u64, max_bytes: MAX_CLIPBOARD_PIXELS as u64, max_dimension: MAX_CLIPBOARD_SIDE };
    let img = rsm_image::decode(png, &limits).ok().filter(|i| i.complete)?;
    let mut bgra = img.rgba;
    for p in bgra.as_chunks_mut::<4>().0 {
        let a = u32::from(p[3]);
        if a != 0 && a != 255 {
            for c in &mut p[..3] {
                *c = ((u32::from(*c) * 255 + a / 2) / a).min(255) as u8;
            }
        }
        p.swap(0, 2);
    }
    Some(ClipboardImage { width: img.width, height: img.height, bgra })
}

/// Lo que se le da a un script. Una imagen o un texto fuera de limites no se entregan.
pub(crate) fn to_web(c: &Clipboard) -> w::ClipboardData {
    let text = fits(c.text.as_ref(), c.html.as_ref());
    let png = c.image.as_ref().filter(|i| i.bgra.len() <= MAX_CLIPBOARD_PIXELS && i.width.max(i.height) <= MAX_CLIPBOARD_SIDE).and_then(|i| {
        let mut rgba = i.bgra.clone();
        for p in rgba.as_chunks_mut::<4>().0 {
            p.swap(0, 2);
        }
        rsm_image::encode_png(i.width, i.height, &rgba, rsm_image::PixelFormat::Straight).ok()
    });
    w::ClipboardData { text: c.text.clone().filter(|_| text), html: c.html.clone().filter(|_| text), png }
}

pub(crate) fn outcome_to_web(o: &ClipboardOutcome) -> w::ClipboardOutcome {
    match o {
        ClipboardOutcome::Ok(c) => w::ClipboardOutcome::Ok(to_web(c)),
        ClipboardOutcome::Blocked => w::ClipboardOutcome::Blocked,
        ClipboardOutcome::NotAllowed => w::ClipboardOutcome::NotAllowed,
        ClipboardOutcome::NotFocused => w::ClipboardOutcome::NotFocused,
        ClipboardOutcome::Failed => w::ClipboardOutcome::Failed,
    }
}

impl Doc {
    /// El elemento que recibe `copy`, `cut` y `paste`: el campo con el foco, donde empieza lo
    /// seleccionado o el elemento con el foco.
    fn clipboard_target(&self) -> Option<NodeId> {
        let field = self.view.ui.focus.filter(|n| self.kind(*n).is_some_and(Kind::is_text));
        field.or_else(|| self.view.selection.map(|s| s.focus.node)).or(self.view.ui.focus)
    }

    /// El evento `copy`, `cut` o `paste`, si el documento tiene scripts (ver
    /// [`w::Window::clipboard_event`]).
    fn clipboard_event(&mut self, kind: &'static str, data: w::ClipboardData) -> (bool, w::ClipboardData) {
        if !self.dom.scripted() {
            return Default::default();
        }
        let mut target = self.clipboard_target();
        // La seleccion empieza en un nodo de texto: el evento va a su elemento.
        if let Some(n) = target
            && self.dom.doc().element(n).is_none()
        {
            target = self.dom.doc().get(n).and_then(|x| x.parent());
        }
        self.js(move |w| w.clipboard_event(target, kind, &data)).unwrap_or_default()
    }

    /// Copiar, Cortar o Pegar. Un oyente que cancela el evento decide lo que se copia (con
    /// `clipboardData`) o impide que se pegue.
    pub(crate) fn clipboard_command(&mut self, host: &mut dyn Host, command: EditCommand, command_id: u32, data: Option<&Clipboard>) {
        if command == EditCommand::Paste {
            let empty = Clipboard::default();
            let data = data.unwrap_or(&empty);
            let (prevented, _) = self.clipboard_event("paste", to_web(data));
            if !prevented {
                if let Some(n) = self.editing() {
                    if let Some(t) = data.text.as_deref() {
                        self.insert_as(n, truncate(t, MAX_FIELD), "insertFromPaste");
                    }
                } else if self.editing_root().is_some() {
                    let text = data.text.as_deref().map(|t| truncate(t, MAX_FIELD).to_string());
                    let html = data.html.as_deref().map(|t| truncate(t, MAX_FIELD).to_string());
                    if text.is_some() || html.is_some() {
                        self.user_edit("insertFromPaste", text, html, None);
                    }
                }
            }
            return;
        }
        let cut = command == EditCommand::Cut;
        let (prevented, set) = self.clipboard_event(if cut { "cut" } else { "copy" }, w::ClipboardData::default());
        if prevented {
            if let Some(c) = from_web(set).filter(|c| *c != Clipboard::default()) {
                host.clipboard_write(command_id, 0, c);
            }
            return;
        }
        let text = self.selected_text();
        if text.is_empty() {
            return;
        }
        // De un campo de texto solo sale texto; de la pagina, tambien HTML, si cabe.
        let field = self.view.ui.focus.is_some_and(|n| self.kind(n).is_some_and(Kind::is_text));
        let html = if field { None } else { self.selected_html().filter(|h| fits(Some(&text), Some(h))) };
        host.clipboard_write(command_id, 0, Clipboard { text: Some(text), html, image: None });
        if cut && let Some(n) = self.editing() {
            let changed = self.view.shared.forms.borrow_mut().get_mut(n).is_some_and(|c| c.edit.insert("", None));
            self.after_edit_as(n, changed, DomEvent::Input("deleteByCut"));
        } else if cut
            && self.editing_root().is_some()
            && let Some(s) = self.view.selection
        {
            let target = s.ordered(self.dom.doc());
            self.user_edit("deleteByCut", None, None, Some(target));
        }
    }
}

/// Elementos que envuelven lo copiado aunque queden por encima de la seleccion.
const WRAPPERS: &str = " a b i u s em strong strike code pre kbd samp var cite q del ins sub sup mark small big font h1 h2 h3 h4 h5 h6 blockquote ul ol li table thead tbody tfoot tr ";
/// Elementos que no se copian, con todo lo que llevan.
const DROPPED: &str = " script style noscript template head title meta link base iframe frame object embed input select textarea ";
const ATTRIBUTES: &str = " href src alt title style colspan rowspan start type dir lang width height color face size ";

fn listed(list: &str, name: &str) -> bool {
    !name.contains(' ') && list.split(' ').any(|w| w == name)
}

fn escape(s: &str, attr: bool, out: &mut String) {
    for c in s.chars() {
        match c {
            '&' => out.push_str("&amp;"),
            '<' => out.push_str("&lt;"),
            '>' => out.push_str("&gt;"),
            '\u{a0}' => out.push_str("&nbsp;"),
            '"' if attr => out.push_str("&quot;"),
            c => out.push(c),
        }
    }
}

impl Doc {
    /// El nombre de un elemento HTML que se copia; `None` si se deja fuera (lo que se ejecuta, lo
    /// que no se ve o no se puede seleccionar, y lo que no es HTML).
    fn copied_name(&self, n: NodeId) -> Option<String> {
        let e = self.dom.doc().element(n).filter(|e| e.namespace == rsm_dom::Namespace::Html)?;
        let name = e.name.as_str().to_string();
        let hidden = self.view.styles.style(n).is_some_and(|st| st.layout.display == Display::None || st.misc.user_select == UserSelect::None);
        (!hidden && !listed(DROPPED, &name)).then_some(name)
    }

    /// `<nombre ...>` con los atributos que no ejecutan nada y las direcciones absolutas.
    fn open_tag(&self, n: NodeId, name: &str, out: &mut String) {
        out.push('<');
        out.push_str(name);
        let base = self.view.shared.base();
        for a in self.dom.doc().element(n).into_iter().flat_map(|e| &e.attributes) {
            let key = a.name.as_str().to_string();
            if a.prefix.is_some() || !listed(ATTRIBUTES, &key) {
                continue;
            }
            let value = if key == "href" || key == "src" {
                let Ok(url) = base.join(&a.value) else { continue };
                let url = url.to_string();
                let safe =
                    ["http:", "https:", "mailto:", "tel:", "ftp:"].iter().any(|p| url.starts_with(p)) || (key == "src" && url.starts_with("data:image/"));
                if !safe {
                    continue;
                }
                url
            } else {
                a.value.to_string()
            };
            out.push(' ');
            out.push_str(&key);
            out.push_str("=\"");
            escape(&value, true, out);
            out.push('"');
        }
        out.push('>');
    }

    /// Lo seleccionado de la pagina como HTML, para copiar.
    pub(crate) fn selected_html(&self) -> Option<String> {
        let doc = self.dom.doc();
        let s = self.view.selection?;
        let nodes = s.nodes(doc);
        let (a, z) = s.ordered(doc);
        // El antepasado comun de los dos extremos, y los nodos entre ellos con sus antepasados.
        let ends: HashSet<NodeId> = std::iter::once(z.node).chain(doc.ancestors(z.node)).collect();
        let root = std::iter::once(a.node).chain(doc.ancestors(a.node)).find(|n| ends.contains(n))?;
        let mut keep = HashSet::new();
        for n in nodes {
            let mut x = Some(n);
            while let Some(y) = x.filter(|y| keep.insert(*y)) {
                x = if y == root { None } else { doc.get(y).and_then(|d| d.parent()) };
            }
        }
        let mut out = String::new();
        let mut closing = Vec::new();
        let mut around: Vec<NodeId> = doc.ancestors(root).collect();
        around.reverse();
        for n in around {
            if let Some(name) = self.copied_name(n).filter(|name| listed(WRAPPERS, name)) {
                self.open_tag(n, &name, &mut out);
                closing.push(name);
            }
        }
        // Preorden con pila propia: `None` cierra el elemento que se abrio.
        let mut todo = vec![(root, None::<String>)];
        while let Some((n, close)) = todo.pop() {
            if let Some(name) = close {
                out.push_str("</");
                out.push_str(&name);
                out.push('>');
                continue;
            }
            if out.len() > MAX_CLIPBOARD_TEXT {
                return None;
            }
            if let Some(t) = doc.get(n).and_then(|d| d.as_text()) {
                let selectable =
                    doc.get(n).and_then(|d| d.parent()).and_then(|p| self.view.styles.style(p)).is_none_or(|st| st.misc.user_select != UserSelect::None);
                let from = if n == a.node { a.position(doc).map_or(0, |p| p.offset) } else { 0 };
                let to = if n == z.node { z.position(doc).map_or(t.len(), |p| p.offset) } else { t.len() };
                if selectable && let Some(t) = t.get(from..to) {
                    escape(t, false, &mut out);
                }
                continue;
            }
            if doc.element(n).is_some() {
                let Some(name) = self.copied_name(n) else { continue };
                if n != root || listed(WRAPPERS, &name) {
                    self.open_tag(n, &name, &mut out);
                    if !matches!(name.as_str(), "br" | "img" | "hr" | "wbr") {
                        todo.push((n, Some(name)));
                    }
                }
            }
            let mut child = doc.get(n).and_then(|d| d.last_child());
            while let Some(c) = child {
                if keep.contains(&c) {
                    todo.push((c, None));
                }
                child = doc.get(c).and_then(|d| d.prev_sibling());
            }
        }
        for name in closing.iter().rev() {
            out.push_str("</");
            out.push_str(name);
            out.push('>');
        }
        (!out.is_empty()).then_some(out)
    }
}
