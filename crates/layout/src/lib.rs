//! Layout: bloque, linea, flex, grid y tablas.
//!
//! Recorrido habitual del integrador:
//! 1. [`Layout::new`] con el [`TextShaper`] y quien conoce el tamano del contenido
//!    reemplazado ([`ReplacedContent`]).
//! 2. Tras cada cambio del DOM, el aviso correspondiente ([`Layout::node_changed`]...) y,
//!    despues de `StyleEngine::restyle`, [`Layout::update`].
//! 3. Consultas de geometria, orden de pintado y deteccion de punteria sobre el resultado.
//!
//! El desplazamiento no exige volver a colocar nada: se guarda aparte
//! ([`Layout::set_scroll`]) y lo aplican las consultas y la pintura.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

mod backface;
mod block;
mod borders;
mod caret;
mod classify;
mod engine;
mod flex;
mod fragment;
mod generated;
mod geom;
mod grid;
mod grid_place;
mod inline;
mod letter;
pub mod limits;
mod lines;
mod motion;
mod multicol;
mod paint;
mod positioned;
mod query;
mod snap;
mod table;
mod text;
mod tree;

pub use caret::TextPosition;
pub use engine::LayoutStats;
pub use fragment::{CollapsedEdge, Frag, ItemKind, Line, LineItem, Lines, Link};
pub use geom::{Affine, MAX_LEN, Rect, Sides};
pub use paint::{Anchor, GlyphPos, GlyphRun, PaintItem, PaintKind, clip_rect, masked};
pub use query::{Hit, ScrollMetrics, Sticky, StickyAxis};
pub use text::{FontRef, ShaperMetrics, text_style};
pub use tree::Part;

use engine::Engine;
use fragment::Store;
use query::Geometry;
use rsm_css::values::UrlRef;
use rsm_css::{ComputedStyle, StyleEngine};
use rsm_dom::{Document, NodeId, QuirksMode};
use rsm_text::TextShaper;
use std::cell::OnceCell;
use std::collections::HashMap;
use std::rc::Rc;
use text::TextCtx;
use tree::{NONE, Tree};

/// Tamano natural del contenido de un elemento reemplazado, en px CSS.
#[derive(Clone, Copy, PartialEq, Debug, Default)]
pub struct NaturalSize {
    pub width: Option<f32>,
    pub height: Option<f32>,
    /// Proporcion ancho/alto, si no se deduce de las medidas (SVG con `viewBox`).
    pub aspect_ratio: Option<f32>,
    /// El ancho y el alto son independientes (controles de formulario, `<iframe>`).
    pub no_ratio: bool,
    /// Linea base desde el borde superior del contenido.
    pub baseline: Option<f32>,
    /// El contenido va centrado en el alto, como el texto de un campo o de un desplegable: la
    /// linea base baja (o sube) con el cuando la caja no mide `height`.
    pub centered: bool,
}

impl NaturalSize {
    /// Contenido con medidas y proporcion propias, como una imagen.
    pub fn fixed(width: f32, height: f32) -> Self {
        Self { width: Some(width), height: Some(height), ..Self::default() }
    }

    /// Contenido sin proporcion, como un control de formulario.
    pub fn control(width: f32, height: f32, baseline: Option<f32>) -> Self {
        Self { no_ratio: true, baseline, ..Self::fixed(width, height) }
    }

    pub fn ratio(&self) -> Option<f32> {
        if self.no_ratio {
            return None;
        }
        let own = match (self.width, self.height) {
            (Some(w), Some(h)) => Some(w / h),
            _ => None,
        };
        self.aspect_ratio.or(own).filter(|r| r.is_finite() && *r > 0.0)
    }
}

/// Alto del contenido de un elemento reemplazado segun su ancho.
pub type WrappedHeight = Rc<dyn Fn(f32) -> f32>;

/// Texto que el navegador pone por su cuenta en una pagina.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum DefaultText {
    /// El de un `<input type=submit>` sin `value`.
    Submit,
    /// El de un `<input type=reset>` sin `value`.
    Reset,
    /// El del `<summary>` de un `<details>` que no tiene uno.
    Summary,
}

/// Lo implementa el integrador, que conoce imagenes, controles, `<canvas>` e `<iframe>`.
pub trait ReplacedContent {
    /// Ese texto en el idioma del navegador.
    fn default_text(&self, what: DefaultText) -> &'static str {
        match what {
            DefaultText::Submit => "Submit",
            DefaultText::Reset => "Reset",
            DefaultText::Summary => "Details",
        }
    }

    /// Tamano natural del elemento. `None` si se comporta como uno corriente (por ejemplo,
    /// un `<object>` que muestra su contenido alternativo). Cuando cambie, hay que avisar con
    /// [`Layout::node_changed`].
    fn natural_size(&self, doc: &Document, node: NodeId, style: &ComputedStyle) -> Option<NaturalSize>;

    /// Con `field-sizing: content`, el tamano que pide lo que el control tiene y, si reparte su
    /// texto en lineas, su alto para cada ancho. `hint` es el estilo de su `::placeholder`. `None`
    /// si no es un control de esos: vale [`ReplacedContent::natural_size`].
    fn content_size(
        &self,
        _doc: &Document,
        _node: NodeId,
        _style: &ComputedStyle,
        _hint: Option<&ComputedStyle>,
    ) -> Option<(NaturalSize, Option<WrappedHeight>)> {
        None
    }

    /// Tamano de una imagen de `content` o `list-style-image`; `None` si no esta disponible.
    fn image_size(&self, _url: &UrlRef) -> Option<NaturalSize> {
        None
    }
}

/// Que se sabe de los estilos desde la ultima pasada.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum StyleChange {
    /// `restyle` no recalculo ningun elemento.
    None,
    /// Alguno pudo cambiar: se comparan todos con los de la pasada anterior.
    Unknown,
}

impl From<rsm_css::RestyleStats> for StyleChange {
    fn from(s: rsm_css::RestyleStats) -> Self {
        if s.elements == 0 { Self::None } else { Self::Unknown }
    }
}

/// Ocupacion aproximada de memoria.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct MemoryUsage {
    pub boxes: usize,
    /// Arbol de cajas, con el texto preparado y los glifos.
    pub box_bytes: usize,
    pub fragments: usize,
    pub fragment_bytes: usize,
}

pub struct Layout {
    tree: Tree,
    store: Store,
    text: TextCtx,
    replaced: Rc<dyn ReplacedContent>,
    viewport: (f32, f32),
    bar: f32,
    quirks: bool,
    line_quirks: bool,
    /// Fragmento del viewport.
    root: u32,
    scroll: HashMap<NodeId, (f32, f32)>,
    root_scroll: (f32, f32),
    /// Elementos a los que estan ajustados los contenedores con `scroll-snap`.
    snapped: HashMap<NodeId, snap::Snapped>,
    geometry: OnceCell<Geometry>,
    /// La de una sola consulta: ver `Layout::geo_for`.
    partial: OnceCell<Geometry>,
    painted: OnceCell<Vec<PaintItem>>,
    container_sizes: HashMap<NodeId, (f32, f32)>,
    stale: bool,
    /// Ultima pasada de estilos revisada (`StyleEngine::restyle_generation`).
    style_generation: u64,
}

impl Layout {
    pub fn new(shaper: Rc<TextShaper>, replaced: Rc<dyn ReplacedContent>) -> Self {
        Self {
            tree: Tree::new(),
            store: Store::default(),
            text: TextCtx::new(shaper),
            replaced,
            viewport: (1280.0, 720.0),
            bar: 15.0,
            quirks: false,
            line_quirks: false,
            root: NONE,
            scroll: HashMap::new(),
            root_scroll: (0.0, 0.0),
            snapped: HashMap::new(),
            geometry: OnceCell::new(),
            partial: OnceCell::new(),
            painted: OnceCell::new(),
            container_sizes: HashMap::new(),
            stale: true,
            style_generation: 0,
        }
    }

    /// Tamano del viewport, con las barras de desplazamiento incluidas.
    pub fn set_viewport(&mut self, width: f32, height: f32) {
        let v = (geom::snap(width).max(0.0), geom::snap(height).max(0.0));
        if v != self.viewport {
            self.viewport = v;
            self.stale = true;
        }
    }

    /// Ancho de las barras de desplazamiento clasicas; 0 si flotan sobre el contenido.
    pub fn set_scrollbar_width(&mut self, width: f32) {
        if width != self.bar {
            self.bar = width.clamp(0.0, 100.0);
            self.tree.clear_caches();
            self.stale = true;
        }
    }

    /// `overflow` del viewport (x, y), el de la raiz o el `<body>` tras el ultimo layout.
    pub fn viewport_overflow(&self) -> (rsm_css::values::Overflow, rsm_css::values::Overflow) {
        self.tree.viewport_overflow
    }

    /// Sin barras ni desplazamiento del usuario en el viewport, como con `overflow: hidden`
    /// (el `scrolling="no"` del `<iframe>` que contiene el documento).
    pub fn set_viewport_scrollable(&mut self, scrollable: bool) {
        if self.tree.viewport_hidden == scrollable {
            self.tree.viewport_hidden = !scrollable;
            self.tree.mark_all();
            self.tree.clear_caches();
            self.stale = true;
        }
    }

    // --- Avisos ---

    /// Cambio el texto de un nodo, un atributo que afecta a su caja (`start`, `value`, `span`,
    /// `colspan`...) o el tamano de su contenido reemplazado.
    pub fn node_changed(&mut self, doc: &Document, node: NodeId) {
        self.tree.mark(doc, node);
    }

    /// Se insertaron, quitaron o movieron hijos de `parent`.
    pub fn children_changed(&mut self, doc: &Document, parent: NodeId) {
        self.tree.mark(doc, parent);
    }

    /// Olvida todo: hojas de fuentes nuevas, cambio de documento...
    pub fn invalidate_all(&mut self) {
        self.tree.mark_all();
        self.text.forget_styles();
        self.stale = true;
        self.style_generation = 0;
    }

    // --- Calculo ---

    /// Pone al dia el layout. `styles` debe estar recalculado para el estado actual de `doc`.
    pub fn update(&mut self, doc: &Document, styles: &StyleEngine, change: StyleChange) -> LayoutStats {
        let mut compared = 0;
        if change == StyleChange::Unknown {
            // Si `rsm-css` sabe que elementos recalculo desde la ultima revision, basta con
            // mirar esos, aunque haya hecho varias pasadas (la de las animaciones va detras de la
            // otra); si no, se comparan todos.
            let only = styles.restyled_after(self.style_generation);
            compared = self.tree.scan_styles(doc, styles, only.as_deref());
            self.style_generation = styles.restyle_generation();
            // Aunque solo cambie la pintura, el apilamiento puede ser otro.
            self.painted.take();
        }
        let quirks = doc.quirks_mode == QuirksMode::Quirks;
        let line_quirks = doc.quirks_mode != QuirksMode::NoQuirks;
        if (quirks, line_quirks) != (self.quirks, self.line_quirks) {
            (self.quirks, self.line_quirks) = (quirks, line_quirks);
            self.tree.mark_all();
        }
        // Un camino de `url()` puede cambiar sin que cambie el estilo de quien lo usa.
        let moved = !self.tree.is_dirty() && !self.stale && self.tree.paths_moved(doc);
        if !self.tree.is_dirty() && !self.stale && !moved && self.root != NONE {
            return LayoutStats { compared, ..LayoutStats::default() };
        }
        self.geometry.take();
        self.partial.take();
        self.painted.take();
        self.stale = false;
        let repl = self.replaced.clone();
        self.tree.update(doc, styles, &*repl);
        self.tree.find_path_users();
        self.tree.read_paths(doc);
        let budget = limits::LAYOUT_BUDGET + 64 * self.tree.boxes.len();
        let kept_bars = match self.root {
            NONE => (0.0, 0.0),
            root => positioned::bars_to_keep(self.store.get(root), self.viewport),
        };
        let mut e = Engine {
            t: &mut self.tree,
            f: &mut self.store,
            doc,
            text: &mut self.text,
            vw: self.viewport.0,
            vh: self.viewport.1,
            bar: self.bar,
            quirks,
            line_quirks,
            root_fill: 0.0,
            kept_bars,
            budget,
            stats: LayoutStats::default(),
            subs: Default::default(),
        };
        let f = e.viewport();
        let mut stats = e.stats;
        stats.boxes = self.tree.rebuilt;
        stats.compared = compared;
        self.root = self.store.add(f);
        self.store.collect(&self.tree, self.root);
        self.scroll.retain(|n, _| doc.get(*n).is_some());
        self.snapped.retain(|n, _| doc.get(*n).is_some());
        self.clamp_scrolls();
        stats
    }

    pub fn memory_usage(&self) -> MemoryUsage {
        let (boxes, box_bytes) = self.tree.memory();
        let (fragments, fragment_bytes) = self.store.memory();
        MemoryUsage { boxes, box_bytes, fragments, fragment_bytes }
    }
}
