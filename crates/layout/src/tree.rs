//! Arbol de cajas. Se conserva entre pasadas: al actualizarlo solo se recorren los elementos
//! marcados y sus ancestros; los subarboles limpios se reutilizan con sus medidas.
//!
//! Cada caja tiene dos listas de hijos: `raw`, que refleja el DOM, y `flow`, la que usa el
//! layout, con las cajas anonimas que exige CSS ya insertadas.

use crate::classify::*;
use crate::fragment::Constraint;
use crate::generated::Generated;
use crate::geom::Sides;
use crate::inline::InlineContent;
use crate::letter::Letter;
use crate::limits::{CACHE_ENTRIES, MAX_BOX_DEPTH, MAX_GENERATED};
use crate::{DefaultText, NaturalSize, ReplacedContent, WrappedHeight};
use rsm_css::values::*;
use rsm_css::{ComputedStyle, PseudoElement, StyleEngine};
use rsm_dom::{Document, NodeData, NodeId};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;

pub(crate) const NONE: u32 = u32::MAX;

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub(crate) enum Kind {
    Block,
    Inline,
    Text,
    Br,
    Wbr,
    Replaced,
    /// Vineta dibujada (`disc`, `circle`, `square`).
    Symbol,
    Flex,
    Grid,
    Table,
    RowGroup,
    Row,
    Col,
    ColGroup,
}

/// De donde sale la caja dentro de su elemento.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub enum Part {
    Element,
    Text,
    Before,
    After,
    Marker,
    /// `::backdrop`: hermano anterior de su elemento, que esta en la capa superior.
    Backdrop,
    /// El `<summary>` que pone el navegador a un `<details>` que no tiene uno.
    Summary,
    /// `::first-letter`: la primera letra de un bloque, con su estilo.
    FirstLetter,
    Anonymous,
}

pub(crate) mod flag {
    /// Participa en lineas (incluye atomicas como `inline-block`).
    pub const INLINE_LEVEL: u32 = 1;
    pub const FLOAT: u32 = 1 << 1;
    pub const OOF: u32 = 1 << 2;
    /// Establece un contexto de formato independiente.
    pub const BFC: u32 = 1 << 3;
    /// Su contenido son lineas (`seq`).
    pub const IFC: u32 = 1 << 4;
    /// Sus margenes se atraviesan: no tiene contenido, borde, relleno ni altura. En un texto,
    /// que solo tiene espacios que se colapsan.
    pub const EMPTY: u32 = 1 << 5;
    pub const CELL: u32 = 1 << 6;
    pub const CAPTION: u32 = 1 << 7;
    /// Algun hijo en flujo tiene un alto porcentual.
    pub const PCT_KIDS: u32 = 1 << 8;
    /// Contiene a los descendientes `absolute`.
    pub const CB_ABS: u32 = 1 << 9;
    /// Contiene tambien a los `fixed`.
    pub const CB_FIXED: u32 = 1 << 10;
    pub const HEADER: u32 = 1 << 11;
    pub const FOOTER: u32 = 1 << 12;
    /// Vineta exterior: no ocupa sitio en el flujo.
    pub const MARKER_OUT: u32 = 1 << 13;
    /// `overflow` se aplico al viewport y no a la caja.
    pub const OVERFLOW_TO_VIEWPORT: u32 = 1 << 14;
    /// Por encima de la profundidad maxima: sus hijos estan en la lista de un ancestro.
    pub const SPILLED: u32 = 1 << 15;
    /// `-webkit-box` vertical con `line-clamp`.
    pub const CLAMP: u32 = 1 << 16;
    pub const FREE: u32 = 1 << 17;
    pub const BUTTON: u32 = 1 << 18;
    /// Elemento de un contenedor flex o grid.
    pub const ITEM: u32 = 1 << 19;
    pub const MULTICOL: u32 = 1 << 20;
    pub const FIELDSET: u32 = 1 << 21;
    pub const LEGEND: u32 = 1 << 22;
    /// Texto solo de espacios en blanco, aunque `white-space` los conserve.
    pub const BLANK: u32 = 1 << 23;
    /// Boton: su `width: auto` es el de su contenido tambien como caja de bloque.
    pub const FIT: u32 = 1 << 24;
    /// Campo de formulario: es reemplazado, pero en una cuadricula se estira como una caja
    /// normal (con `justify-self` y `align-self` en `normal`).
    pub const CONTROL: u32 = 1 << 25;
}
use flag::*;

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub(crate) enum SeqKind {
    Open,
    /// Continuacion de una caja en linea partida por un bloque.
    Reopen,
    Close,
    /// Fin provisional de una caja en linea partida por un bloque.
    Suspend,
    Text,
    Break,
    Wbr,
    Atomic,
    Float,
    Oof,
}

#[derive(Clone, Copy, PartialEq, Eq, Debug, Hash)]
pub(crate) struct Seq {
    pub kind: SeqKind,
    pub bx: u32,
}

enum Piece {
    Inline(Seq),
    Block(u32),
}

#[derive(Default)]
pub(crate) struct Cache {
    /// Medidas con alto indefinido y con alto impuesto, por separado para que unas no
    /// desalojen a las otras.
    pub open: Vec<(Constraint, u32)>,
    pub fixed: Vec<(Constraint, u32)>,
    /// Anchos minimo y maximo del contenido.
    pub min_max: Option<(f32, f32)>,
    pub table: Option<Rc<crate::table::Model>>,
}

impl Cache {
    pub fn get(&self, c: &Constraint) -> Option<u32> {
        let v = if c.h.is_none() { &self.open } else { &self.fixed };
        v.iter().find(|e| e.0 == *c).map(|e| e.1)
    }
    /// Cualquier medida guardada, mejor si es con ese ancho.
    pub fn any(&self, w: f32) -> Option<u32> {
        let all = || self.fixed.iter().chain(&self.open).rev();
        all().find(|e| e.0.w == w).or_else(|| all().next()).map(|e| e.1)
    }
    pub fn put(&mut self, c: Constraint, f: u32) {
        let v = if c.h.is_none() { &mut self.open } else { &mut self.fixed };
        if v.len() >= CACHE_ENTRIES {
            v.remove(0);
        }
        if v.capacity() == 0 {
            v.reserve_exact(1);
        }
        v.push((c, f));
    }
}

pub(crate) struct LBox {
    /// Elemento o nodo de texto; en las generadas, el elemento que las origina.
    pub node: Option<NodeId>,
    pub part: Part,
    pub kind: Kind,
    pub flags: u32,
    pub style: Rc<ComputedStyle>,
    /// Padre en la lista `raw`.
    pub parent: u32,
    /// Caja en cuyo `flow` o `seq` aparece.
    pub host: u32,
    pub raw: Box<[u32]>,
    pub flow: Box<[u32]>,
    pub seq: Box<[Seq]>,
    /// Texto generado; `None` si se lee del DOM.
    pub text: Option<Rc<str>>,
    pub inline: Option<Rc<InlineContent>>,
    pub cache: Option<Box<Cache>>,
    /// Pasada en la que se creo o cambio.
    pub(crate) touched: u32,
    seen: u32,
}

impl LBox {
    pub fn is(&self, f: u32) -> bool {
        self.flags & f != 0
    }
}

struct Slot {
    node: NodeId,
    style: Option<Rc<ComputedStyle>>,
    bx: u32,
    dirty: bool,
    kid_dirty: bool,
}

struct Frame {
    /// Caja propia, o `NONE` si el elemento no genera.
    bx: u32,
    /// Marco que recibe las cajas de los hijos.
    sink: usize,
    out: Vec<u32>,
    next: Option<NodeId>,
    style: Rc<ComputedStyle>,
    depth: u32,
    force: bool,
    /// Pseudoelemento `::after` pendiente de anadir.
    after: Option<(NodeId, Rc<ComputedStyle>)>,
}

/// Datos de solo lectura de una pasada.
#[derive(Clone, Copy)]
struct Source<'a> {
    doc: &'a Document,
    styles: &'a StyleEngine,
    repl: &'a dyn ReplacedContent,
}

pub(crate) struct Tree {
    pub boxes: Vec<LBox>,
    free: Vec<u32>,
    slots: Vec<Option<Slot>>,
    pub root: u32,
    pub(crate) stamp: u32,
    pub natural: HashMap<u32, NaturalSize>,
    /// Las que ademas cambian de alto con el ancho.
    pub wrapped: HashMap<u32, WrappedHeight>,
    /// Bordes colapsados de las celdas y tablas, que deciden sus vecinas.
    pub borders: HashMap<u32, Sides>,
    pub generated: Generated,
    /// Contenedores de consultas, para informar de sus tamanos.
    pub containers: HashSet<u32>,
    /// Caminos de `offset-path: url()`.
    pub(crate) paths: crate::motion::Paths,
    pub lang: Option<String>,
    /// `::before` y `::after` mostrados de cada elemento en la ultima construccion (tambien los de
    /// `display: contents`, sin caja propia, y los que no llegan a dejar caja), para saber si
    /// cambian.
    loose: HashMap<NodeId, [Option<Rc<ComputedStyle>>; 2]>,
    /// Estilo `::first-letter` de los elementos que tienen una regla para el.
    pub letter_styles: HashMap<NodeId, Rc<ComputedStyle>>,
    /// Primera letra dada a cada caja de texto, y el texto que la tiene de cada bloque.
    pub letters: HashMap<u32, Letter>,
    pub letter_of: HashMap<u32, u32>,
    /// Caja `::backdrop` de cada elemento de la capa superior.
    backdrops: HashMap<NodeId, u32>,
    all_dirty: bool,
    any_dirty: bool,
    anon_style: Option<(Rc<ComputedStyle>, Rc<ComputedStyle>)>,
    /// `overflow` de la raiz o del `<body>`, que se aplica al viewport.
    pub viewport_overflow: (Overflow, Overflow),
    /// Caja del `<body>`.
    pub body: Option<u32>,
    /// Cajas creadas en la ultima pasada.
    pub rebuilt: usize,
    /// El viewport no muestra barras ni se desplaza con la rueda (`<iframe scrolling=no>`).
    pub viewport_hidden: bool,
    /// Elementos que han tenido `scroll-snap-type`: los unicos que puede haber que volver a
    /// ajustar.
    pub snaps: HashSet<NodeId>,
}

/// Estilo de un `::before` o `::after` que genera caja: con `display: none` no hay ninguna.
fn shown_pseudo(styles: &StyleEngine, node: NodeId, p: PseudoElement) -> Option<Rc<ComputedStyle>> {
    styles.pseudo_style(node, p).filter(|s| s.layout.display != Display::None)
}

/// El `<summary>` de un `<details>`: su primer hijo que lo es.
fn summary_of(doc: &Document, details: NodeId) -> Option<NodeId> {
    doc.children(details).find(|&c| doc.element(c).is_some_and(|e| e.is_html("summary")))
}

/// Como Chrome, un `<details>` cerrado tampoco muestra su texto suelto (sus elementos los oculta
/// la hoja del navegador).
fn in_closed_details(doc: &Document, parent: Option<NodeId>) -> bool {
    parent.and_then(|p| doc.element(p)).is_some_and(|p| p.is_html("details") && p.attr("open").is_none())
}

/// Estilo del `::backdrop` de un elemento de estilo `own`, si tiene que verse.
fn shown_backdrop(styles: &StyleEngine, node: NodeId, own: &ComputedStyle) -> Option<Rc<ComputedStyle>> {
    if own.top_layer == 0 {
        return None;
    }
    shown_pseudo(styles, node, PseudoElement::Backdrop)
}

impl Tree {
    pub fn new() -> Self {
        Self {
            boxes: Vec::new(),
            free: Vec::new(),
            slots: Vec::new(),
            root: NONE,
            stamp: 0,
            natural: HashMap::new(),
            wrapped: HashMap::new(),
            borders: HashMap::new(),
            generated: Generated::default(),
            containers: HashSet::new(),
            paths: Default::default(),
            lang: None,
            loose: HashMap::new(),
            letter_styles: HashMap::new(),
            letters: HashMap::new(),
            letter_of: HashMap::new(),
            backdrops: HashMap::new(),
            all_dirty: true,
            any_dirty: true,
            anon_style: None,
            viewport_overflow: (Overflow::Visible, Overflow::Visible),
            body: None,
            rebuilt: 0,
            viewport_hidden: false,
            snaps: HashSet::new(),
        }
    }

    pub fn b(&self, i: u32) -> &LBox {
        &self.boxes[i as usize]
    }
    pub fn bm(&mut self, i: u32) -> &mut LBox {
        &mut self.boxes[i as usize]
    }

    // --- Avisos ---

    pub fn mark_all(&mut self) {
        self.all_dirty = true;
    }

    /// Marca un nodo y deja constancia en sus ancestros.
    pub fn mark(&mut self, doc: &Document, node: NodeId) {
        if self.all_dirty {
            return;
        }
        self.any_dirty = true;
        if let Some(s) = self.slot_mut(node) {
            s.dirty = true;
        }
        let mut up = doc.flat_parent(node);
        while let Some(a) = up {
            up = doc.flat_parent(a);
            match self.slot_mut(a) {
                // Un ancestro ya avisado tiene avisados a los suyos.
                Some(s) if s.kid_dirty => break,
                Some(s) => s.kid_dirty = true,
                None => {}
            }
        }
    }

    pub fn is_dirty(&self) -> bool {
        self.any_dirty || self.all_dirty
    }

    fn slot(&self, n: NodeId) -> Option<&Slot> {
        self.slots.get(n.index())?.as_ref().filter(|s| s.node == n)
    }
    fn slot_mut(&mut self, n: NodeId) -> Option<&mut Slot> {
        self.slots.get_mut(n.index())?.as_mut().filter(|s| s.node == n)
    }
    fn slot_entry(&mut self, n: NodeId) -> &mut Slot {
        let i = n.index();
        if self.slots.len() <= i {
            self.slots.resize_with(i + 1, || None);
        }
        let s = &mut self.slots[i];
        if s.as_ref().is_some_and(|s| s.node != n) {
            *s = None;
        }
        s.get_or_insert(Slot { node: n, style: None, bx: NONE, dirty: true, kid_dirty: true })
    }

    /// Caja principal de un elemento o nodo de texto.
    pub fn box_of(&self, n: NodeId) -> Option<u32> {
        self.slot(n).map(|s| s.bx).filter(|&b| b != NONE)
    }

    /// Estilo con el que se coloco un elemento.
    pub fn element_style(&self, n: NodeId) -> Option<&Rc<ComputedStyle>> {
        self.slot(n)?.style.as_ref()
    }

    /// Compara los estilos con los de la ultima pasada. Los cambios que solo afectan a la
    /// pintura se aplican en el sitio; los demas marcan el elemento.
    /// Con `only`, solo se miran esos elementos: los que `rsm-css` recalculo desde la
    /// pasada anterior.
    /// Devuelve cuantos se compararon.
    pub fn scan_styles(&mut self, doc: &Document, styles: &StyleEngine, only: Option<&[NodeId]>) -> usize {
        if self.all_dirty {
            return 0;
        }
        let mut compared = 0;
        match only {
            Some(list) => {
                for &n in list {
                    if self.slot(n).is_some() {
                        compared += 1;
                        self.scan_slot(doc, styles, n.index());
                    }
                }
            }
            None => {
                for i in 0..self.slots.len() {
                    compared += usize::from(self.slots[i].is_some());
                    self.scan_slot(doc, styles, i);
                }
            }
        }
        compared
    }

    fn scan_slot(&mut self, doc: &Document, styles: &StyleEngine, i: usize) {
        let Some(s) = &self.slots[i] else { return };
        let (node, bx) = (s.node, s.bx);
        if s.dirty || doc.element(node).is_none() {
            return;
        }
        let new = styles.style(node);
        let same = match (&s.style, &new) {
            (None, None) => return,
            (Some(a), Some(b)) => Rc::ptr_eq(a, b),
            _ => false,
        };
        let pseudo = self.pseudo_changed(node, bx, styles, !same);
        if same && !pseudo {
            return;
        }
        let paint = !pseudo && bx != NONE && !self.b(bx).is(SPILLED) && matches!((&s.style, &new), (Some(a), Some(b)) if only_paint_differs(a, b));
        if !paint {
            self.mark(doc, node);
            return;
        }
        let Some(new) = new else { return };
        self.repaint_style(bx, &new);
        if let Some(s) = self.slot_mut(node) {
            s.style = Some(new);
        }
    }

    fn pseudo_changed(&self, node: NodeId, bx: u32, styles: &StyleEngine, own: bool) -> bool {
        // Sin caja (oculto con `display: none`), sus pseudoelementos no se muestran: da igual
        // como sean. Si el elemento se muestra, cambia su propio estilo y se rehace igualmente.
        if bx == NONE && !self.loose.contains_key(&node) && styles.style(node).is_none_or(|s| s.layout.display == Display::None) {
            return false;
        }
        let old = |part: Part| {
            let i = match part {
                Part::Before => Some(0),
                Part::After => Some(1),
                _ => None,
            };
            if let Some(i) = i {
                return self.loose.get(&node).and_then(|l| l[i].as_ref());
            }
            if bx == NONE {
                return None;
            }
            let raw = &self.b(bx).raw;
            raw.iter().map(|&c| self.b(c)).find(|c| c.part == part && c.node == Some(node)).map(|c| &c.style)
        };
        // El estilo guardado de una vineta lleva ajustes propios: se miran sus partes.
        let marker = old(Part::Marker).is_some_and(|a| {
            own || styles
                .pseudo_style(node, PseudoElement::Marker)
                .is_none_or(|b| a.font != b.font || a.text.color != b.text.color || a.misc.content != b.misc.content)
        });
        let letter = match (self.letter_styles.get(&node), styles.matched_pseudo_style(node, PseudoElement::FirstLetter)) {
            (None, None) => false,
            (Some(a), Some(b)) => !Rc::ptr_eq(a, &b) && **a != *b,
            _ => true,
        };
        let backdrop = self.backdrops.get(&node).map(|&b| &self.b(b).style);
        let wanted = styles.style(node).and_then(|s| shown_backdrop(styles, node, &s));
        marker
            || letter
            || match (backdrop, wanted) {
                (None, None) => false,
                (Some(a), Some(b)) => !Rc::ptr_eq(a, &b) && **a != *b,
                _ => true,
            }
            || [(Part::Before, PseudoElement::Before), (Part::After, PseudoElement::After)].into_iter().any(
                // Uno con `display: none` no tiene caja: no cuenta.
                |(part, p)| match (old(part), shown_pseudo(styles, node, p)) {
                    (None, None) => false,
                    // Las variables ya estan sustituidas en los valores: si solo cambia su mapa, la
                    // caja del pseudoelemento no cambia.
                    (Some(a), Some(b)) => !Rc::ptr_eq(a, &b) && **a != *b && (a.original_display != b.original_display || !a.diff(&b).is_empty()),
                    _ => true,
                },
            )
    }

    /// Cambia el estilo de una caja y de las que comparten el suyo (texto y anonimas).
    fn repaint_style(&mut self, bx: u32, new: &Rc<ComputedStyle>) {
        let old = std::mem::replace(&mut self.bm(bx).style, new.clone());
        let kids: Vec<u32> = {
            let b = self.b(bx);
            b.raw.iter().chain(b.flow.iter()).copied().collect()
        };
        let anon = Rc::new(anonymous(new));
        for k in kids {
            let b = self.bm(k);
            match b.part {
                // El texto de un hijo `display: contents` tiene el estilo de este.
                Part::Text if Rc::ptr_eq(&b.style, &old) => b.style = new.clone(),
                Part::Anonymous if b.host == bx && b.kind != Kind::Text => b.style = anon.clone(),
                Part::Anonymous if b.kind == Kind::Text && Rc::ptr_eq(&b.style, &old) => {
                    b.style = new.clone();
                }
                _ => {}
            }
        }
    }

    // --- Construccion ---

    /// Pone al dia el arbol con el DOM y los estilos.
    pub fn update(&mut self, doc: &Document, styles: &StyleEngine, repl: &dyn ReplacedContent) {
        self.rebuilt = 0;
        if !self.is_dirty() {
            return;
        }
        if self.all_dirty {
            self.boxes.clear();
            self.free.clear();
            self.slots.clear();
            self.natural.clear();
            self.wrapped.clear();
            self.borders.clear();
            self.generated = Generated::default();
            self.containers.clear();
            self.loose.clear();
            self.letter_styles.clear();
            self.letters.clear();
            self.letter_of.clear();
            self.backdrops.clear();
            self.snaps.clear();
            self.root = NONE;
        }
        self.stamp += 1;
        let old_root = self.root;
        let mut out = Vec::new();
        if let Some(html) = doc.document_element() {
            self.lang = doc.attr(html, "lang").map(str::to_string);
            self.build(Source { doc, styles, repl }, html, &mut out);
        }
        self.root = out.first().copied().unwrap_or(NONE);
        if self.root != NONE {
            (self.bm(out[0]).parent, self.bm(out[0]).host) = (NONE, NONE);
        }
        if old_root != NONE && old_root != self.root && !self.b(old_root).is(FREE) {
            self.free_subtree(old_root);
        }
        self.propagate_overflow(doc);
        self.all_dirty = false;
        self.any_dirty = false;
        for b in Generated::resolve(self, doc) {
            let mut host = self.b(b).host;
            if host != NONE {
                self.bm(host).inline = None;
            }
            host = b;
            self.invalidate_up(host);
        }
    }

    /// El desbordamiento de la raiz, o en su defecto el del `<body>`, es el del viewport.
    fn propagate_overflow(&mut self, doc: &Document) {
        self.viewport_overflow = (Overflow::Visible, Overflow::Visible);
        if self.root == NONE {
            return;
        }
        let of = |t: &Self, b: u32| {
            let l = &t.b(b).style.layout;
            (l.overflow_x, l.overflow_y)
        };
        let visible = |o: (Overflow, Overflow)| o.0 == Overflow::Visible && o.1 == o.0;
        let is_body = |c: &NodeId| doc.element(*c).is_some_and(|e| e.is_html("body"));
        let body = self.b(self.root).node.and_then(|h| doc.children(h).find(is_body)).and_then(|n| self.box_of(n));
        self.body = body;
        let from = if !visible(of(self, self.root)) { Some(self.root) } else { body.filter(|&b| !visible(of(self, b))) };
        if let Some(f) = from {
            self.viewport_overflow = of(self, f);
        }
        if self.viewport_hidden {
            self.viewport_overflow = (Overflow::Hidden, Overflow::Hidden);
        }
        for b in [Some(self.root), body].into_iter().flatten() {
            let want = from == Some(b);
            if self.b(b).is(OVERFLOW_TO_VIEWPORT) != want {
                self.bm(b).flags ^= OVERFLOW_TO_VIEWPORT;
                self.invalidate_up(b);
            }
        }
    }

    /// Olvida las medidas de una caja y de todas las que la contienen.
    pub fn invalidate_up(&mut self, mut b: u32) {
        while b != NONE {
            let x = self.bm(b);
            x.cache = None;
            b = x.host;
        }
    }

    /// Olvida todas las medidas (cambio de viewport).
    pub fn clear_caches(&mut self) {
        for b in &mut self.boxes {
            b.cache = None;
        }
    }

    pub(crate) fn alloc(&mut self, b: LBox) -> u32 {
        self.rebuilt += 1;
        if let Some(i) = self.free.pop() {
            self.boxes[i as usize] = b;
            return i;
        }
        self.boxes.push(b);
        (self.boxes.len() - 1) as u32
    }

    pub(crate) fn new_box(&self, node: Option<NodeId>, part: Part, kind: Kind, style: Rc<ComputedStyle>) -> LBox {
        LBox {
            node,
            part,
            kind,
            flags: 0,
            style,
            parent: NONE,
            host: NONE,
            raw: Box::default(),
            flow: Box::default(),
            seq: Box::default(),
            text: None,
            inline: None,
            cache: None,
            touched: self.stamp,
            seen: self.stamp,
        }
    }

    pub(crate) fn free_subtree(&mut self, b: u32) {
        let mut stack = vec![b];
        while let Some(i) = stack.pop() {
            if self.b(i).is(FREE) {
                continue;
            }
            let x = self.bm(i);
            let (node, part) = (x.node, x.part);
            let raw = std::mem::take(&mut x.raw);
            let flow = std::mem::take(&mut x.flow);
            x.seq = Box::default();
            (x.inline, x.cache, x.text) = (None, None, None);
            x.flags = FREE;
            stack.extend(raw.iter().copied().filter(|&c| self.b(c).parent == i));
            stack.extend(flow.iter().copied().filter(|&c| self.is_wrapper(c, i)));
            self.free.push(i);
            // La primera letra se va con su texto o con el bloque de la regla.
            if let Some(l) = self.letters.remove(&i) {
                self.letter_of.remove(&l.block);
                stack.push(l.bx);
            }
            if let Some(l) = self.letter_of.remove(&i).and_then(|t| self.letters.remove(&t)) {
                stack.push(l.bx);
            }
            self.natural.remove(&i);
            self.wrapped.remove(&i);
            self.borders.remove(&i);
            self.containers.remove(&i);
            self.generated.forget(i);
            if part == Part::Backdrop
                && let Some(n) = node
                && self.backdrops.get(&n) == Some(&i)
            {
                self.backdrops.remove(&n);
            }
            if matches!(part, Part::Element | Part::Text)
                && let Some(s) = node.and_then(|n| self.slot_mut(n))
                && s.bx == i
            {
                s.bx = NONE;
            }
        }
    }

    /// `c` es una caja anonima creada al ordenar el contenido de `host`.
    fn is_wrapper(&self, c: u32, host: u32) -> bool {
        let c = self.b(c);
        c.part == Part::Anonymous && c.host == host && c.parent == host && c.kind != Kind::Text
    }

    fn build(&mut self, src: Source, top: NodeId, result: &mut Vec<u32>) {
        // Marco ficticio que recibe la caja raiz.
        let mut frames =
            vec![Frame { bx: NONE, sink: 0, out: Vec::new(), next: None, style: ComputedStyle::initial(), depth: 0, force: self.all_dirty, after: None }];
        self.enter(src, top, &mut frames);
        while frames.len() > 1 {
            let i = frames.len() - 1;
            if let Some(c) = frames[i].next {
                frames[i].next = src.doc.flat_next_sibling(c);
                self.enter(src, c, &mut frames);
                continue;
            }
            let Some(mut f) = frames.pop() else { break };
            if let Some((node, st)) = f.after.take() {
                let b = self.pseudo_box(src, node, Part::After, st);
                if f.sink == i { f.out.push(b) } else { frames[f.sink].out.push(b) }
            }
            if f.bx != NONE {
                if let Some(n) = self.b(f.bx).node.filter(|&n| src.doc.element(n).is_some_and(|e| e.is_html("details"))) {
                    self.summary_first(src.doc, n, &mut f.out);
                }
                self.leave(f.bx, f.out);
            }
        }
        result.append(&mut frames[0].out);
    }

    fn enter_text(&mut self, node: NodeId, text: &str, frames: &mut [Frame]) {
        let Some(up) = frames.last() else { return };
        let (sink, style, force) = (up.sink, up.style.clone(), up.force);
        let up_box = frames[sink].bx;
        let stamp = self.stamp;
        let s = self.slot_entry(node);
        let (old, dirty) = (s.bx, s.dirty);
        (s.dirty, s.kid_dirty) = (false, false);
        if text.is_empty() {
            s.bx = NONE;
            return;
        }
        let b = if old != NONE && self.b(old).parent == up_box {
            let x = self.bm(old);
            x.seen = stamp;
            if dirty || force || !Rc::ptr_eq(&x.style, &style) {
                x.style = style;
                x.touched = stamp;
                x.flags = INLINE_LEVEL | if all_collapsible(text, &x.style) { EMPTY } else { 0 } | if only_white_space(text) { BLANK } else { 0 };
            }
            old
        } else {
            let blank = all_collapsible(text, &style);
            let mut x = self.new_box(Some(node), Part::Text, Kind::Text, style);
            x.flags = INLINE_LEVEL | if blank { EMPTY } else { 0 } | if only_white_space(text) { BLANK } else { 0 };
            let b = self.alloc(x);
            self.slot_entry(node).bx = b;
            b
        };
        frames[sink].out.push(b);
    }

    fn enter(&mut self, src: Source, node: NodeId, frames: &mut Vec<Frame>) {
        let Source { doc, styles, repl } = src;
        let Some(data) = doc.get(node) else { return };
        let e = match &data.data {
            NodeData::Text(t) => return self.enter_text(node, if in_closed_details(doc, data.parent()) { "" } else { t }, frames),
            NodeData::Element(e) => e,
            _ => return,
        };
        let Some(up) = frames.last() else { return };
        let (sink, depth, force) = (up.sink, up.depth, up.force);
        let up_box = frames[sink].bx;
        let stamp = self.stamp;
        let style = styles.style(node);
        if style.as_ref().is_some_and(|s| s.misc.scroll_snap_type.axis.is_some()) {
            self.snaps.insert(node);
        }
        let s = self.slot_entry(node);
        let (old, dirty) = (s.bx, s.dirty);
        let clean = !force && !dirty && !s.kid_dirty && old != NONE && matches!((&s.style, &style), (Some(a), Some(b)) if Rc::ptr_eq(a, b));
        (s.dirty, s.kid_dirty) = (false, false);
        s.style = style.clone();
        // Una caja que se reutiliza conserva sus pseudoelementos (y lo apuntado de ellos).
        if !clean && !self.loose.is_empty() {
            self.loose.remove(&node);
        }
        if !clean {
            match styles.matched_pseudo_style(node, PseudoElement::FirstLetter) {
                Some(letter) => self.letter_styles.insert(node, letter),
                None => self.letter_styles.remove(&node),
            };
        }
        let s = self.slot_entry(node);
        let Some(style) = style.filter(|s| s.layout.display != Display::None) else {
            // La caja anterior, si la habia, la retira su antiguo padre.
            s.bx = NONE;
            return;
        };
        let is_root = frames.len() == 1;
        if style.layout.display == Display::Contents && !is_root && !maybe_replaced(e) {
            s.bx = NONE;
            let pseudo = [PseudoElement::Before, PseudoElement::After].map(|p| shown_pseudo(styles, node, p));
            let [before, after] = pseudo.clone();
            if pseudo.iter().any(Option::is_some) {
                self.loose.insert(node, pseudo);
            } else {
                self.loose.remove(&node);
            }
            if let Some(p) = before {
                let b = self.pseudo_box(src, node, Part::Before, p);
                frames[sink].out.push(b);
            }
            frames.push(Frame {
                bx: NONE,
                sink,
                out: Vec::new(),
                next: doc.flat_first_child(node),
                style,
                depth,
                // Sin caja propia no se sabe que habia debajo: se recorre, sin forzar.
                force,
                after: after.map(|p| (node, p)),
            });
            return;
        }
        // Los descendientes con `match-parent` dependen de este valor sin cambiar de estilo.
        let realigned = old != NONE && {
            let t = &self.b(old).style.text;
            t.text_align != style.text.text_align || t.direction != style.text.direction
        };
        let same_parent = old != NONE && self.b(old).parent == up_box;
        if clean && same_parent && !self.b(old).is(SPILLED) {
            // El telon, si lo habia, se queda con su elemento.
            if let Some(&b) = self.backdrops.get(&node) {
                self.bm(b).seen = stamp;
                frames[sink].out.push(b);
            }
            self.bm(old).seen = stamp;
            frames[sink].out.push(old);
            return;
        }
        let force = force || realigned || (old != NONE && !same_parent);
        let mut wrapped = None;
        let natural = if !maybe_replaced(e) || plain_toggle(e, &style) {
            None
        } else if style.misc.field_sizing == FieldSizing::Content
            && let Some((n, w)) = repl.content_size(doc, node, &style, styles.pseudo_style(node, PseudoElement::Placeholder).as_deref())
        {
            wrapped = w;
            Some(n)
        } else {
            repl.natural_size(doc, node, &style)
        };
        let in_flex = up_box != NONE && matches!(self.b(up_box).kind, Kind::Flex | Kind::Grid);
        let (kind, flags) = classify(e, &style, natural.is_some(), in_flex, is_root);
        let spilled = depth >= MAX_BOX_DEPTH;
        let flags = flags | if spilled { SPILLED } else { 0 };
        // Un cambio propio rehace la caja; si solo cambio algo dentro, se conserva.
        let reuse = old != NONE && same_parent && self.b(old).kind == kind;
        let own_change = force || dirty || !reuse || !Rc::ptr_eq(&self.b(old).style, &style);
        let b = if reuse {
            let x = self.bm(old);
            x.seen = stamp;
            x.cache = None;
            x.flags = flags | (x.flags & (IFC | EMPTY | PCT_KIDS | OVERFLOW_TO_VIEWPORT));
            if own_change {
                x.touched = stamp;
            }
            x.style = style.clone();
            old
        } else {
            let mut x = self.new_box(Some(node), Part::Element, kind, style.clone());
            x.flags = flags;
            let b = self.alloc(x);
            self.slot_entry(node).bx = b;
            b
        };
        match natural {
            Some(n) => self.natural.insert(b, n),
            None => self.natural.remove(&b),
        };
        match wrapped {
            Some(w) => self.wrapped.insert(b, w),
            None => self.wrapped.remove(&b),
        };
        if style.layout.container_type != ContainerType::Normal {
            self.containers.insert(b);
        } else {
            self.containers.remove(&b);
        }
        self.backdrops.remove(&node);
        if let Some(st) = shown_backdrop(styles, node, &style) {
            let backdrop = self.pseudo_box(src, node, Part::Backdrop, st);
            self.backdrops.insert(node, backdrop);
            frames[sink].out.push(backdrop);
        }
        frames[sink].out.push(b);
        let mut f = Frame {
            bx: b,
            sink: if spilled { sink } else { frames.len() },
            out: Vec::new(),
            next: doc.flat_first_child(node),
            style: style.clone(),
            // Una tabla puede anadir una fila y una celda anonimas.
            depth: depth + if kind == Kind::Table { 3 } else { 1 },
            force,
            after: None,
        };
        if matches!(kind, Kind::Replaced | Kind::Br | Kind::Wbr) {
            f.next = None;
            frames.push(f);
            return;
        }
        let mut pre = Vec::new();
        // Los pseudoelementos se conservan si el elemento no cambio.
        let prior = |t: &mut Self, part: Part| {
            if own_change || spilled {
                return None;
            }
            let raw = &t.b(b).raw;
            let p = raw.iter().copied().find(|&c| t.b(c).part == part && t.b(c).node == Some(node));
            if let Some(p) = p {
                t.bm(p).seen = stamp;
            }
            p
        };
        if !spilled && style.layout.display == Display::ListItem {
            let m = prior(self, Part::Marker).or_else(|| {
                let st = styles.pseudo_style(node, PseudoElement::Marker)?;
                self.marker_box(src, node, &style, st)
            });
            pre.extend(m);
        }
        let shown = [PseudoElement::Before, PseudoElement::After].map(|p| shown_pseudo(styles, node, p));
        if shown.iter().any(Option::is_some) {
            self.loose.insert(node, shown.clone());
        }
        let [before, after] = shown;
        if let Some(p) = before {
            let p = prior(self, Part::Before).unwrap_or_else(|| self.pseudo_box(src, node, Part::Before, p));
            pre.push(p);
        }
        if let Some(p) = after {
            f.after = Some((node, p));
        }
        if let Some(default) = button_input(e) {
            // Como en Chrome, sin texto conserva su linea.
            let label = e.attr("value").or(default.map(|d| repl.default_text(d))).filter(|l| !l.is_empty()).unwrap_or("\u{200b}");
            pre.push(self.text_box(node, label.into(), style.clone()));
            f.next = None;
        }
        if e.is_html("details") && summary_of(doc, node).is_none() {
            let open = e.attr("open").is_some();
            let b = prior(self, Part::Summary).unwrap_or_else(|| self.default_summary(node, &style, open, repl.default_text(DefaultText::Summary)));
            pre.push(b);
        }
        if spilled {
            frames[sink].out.append(&mut pre);
        } else {
            f.out = pre;
        }
        frames.push(f);
    }

    /// Cierra una caja: sustituye sus hijos, libera los que ya no estan y rehace `flow`.
    pub(crate) fn leave(&mut self, b: u32, out: Vec<u32>) {
        let stamp = self.stamp;
        for &c in &out {
            let c = self.bm(c);
            (c.parent, c.seen) = (b, stamp);
        }
        let old = std::mem::replace(&mut self.bm(b).raw, out.into());
        for &c in &old {
            let x = self.b(c);
            if !x.is(FREE) && x.parent == b && x.seen != stamp {
                self.free_subtree(c);
            }
        }
        if self.b(b).kind != Kind::Inline {
            self.place_letter(b);
            let raw = std::mem::take(&mut self.bm(b).raw);
            self.arrange(b, &raw);
            self.bm(b).raw = raw;
        }
    }

    fn text_box(&mut self, node: NodeId, text: Rc<str>, style: Rc<ComputedStyle>) -> u32 {
        let mut x = self.new_box(Some(node), Part::Anonymous, Kind::Text, style);
        x.flags = INLINE_LEVEL | if all_collapsible(&text, &x.style) { EMPTY } else { 0 };
        x.text = Some(text);
        self.alloc(x)
    }

    /// El `<summary>` del navegador: el triangulo y su nombre en una linea.
    fn default_summary(&mut self, node: NodeId, details: &ComputedStyle, open: bool, label: &str) -> u32 {
        let mut style = anonymous(details);
        Rc::make_mut(&mut style.layout).display = Display::Block;
        let style = Rc::new(style);
        let mut x = self.new_box(Some(node), Part::Summary, Kind::Block, style.clone());
        x.flags = 0;
        let b = self.alloc(x);
        let marker = if open { '\u{25be}' } else { '\u{25b8}' };
        let text = self.text_box(node, format!("{marker} {label}").into(), style);
        self.leave(b, vec![text]);
        b
    }

    /// Como Chrome, el `<summary>` de un `<details>` va arriba aunque no sea su primer hijo (detras
    /// del `::marker` y el `::before` del propio `<details>`).
    fn summary_first(&self, doc: &Document, details: NodeId, out: &mut [u32]) {
        let Some(summary) = summary_of(doc, details) else { return };
        let own = |b: u32| self.b(b).node == Some(details) && matches!(self.b(b).part, Part::Marker | Part::Before);
        let from = out.iter().position(|&b| !own(b));
        let at = out.iter().position(|&b| self.b(b).node == Some(summary));
        if let (Some(from), Some(at)) = (from, at)
            && at > from
        {
            out[from..=at].rotate_right(1);
        }
    }

    /// Texto que se conocera al resolver contadores y comillas.
    fn pending_text(&mut self, node: NodeId, style: Rc<ComputedStyle>) -> u32 {
        let b = self.text_box(node, "".into(), style);
        self.bm(b).flags &= !EMPTY;
        b
    }

    fn image_box(&mut self, node: NodeId, st: &ComputedStyle, n: NaturalSize) -> u32 {
        let mut x = self.new_box(Some(node), Part::Anonymous, Kind::Replaced, Rc::new(anonymous(st)));
        x.flags = INLINE_LEVEL | BFC;
        let b = self.alloc(x);
        self.natural.insert(b, n);
        b
    }

    fn pseudo_box(&mut self, src: Source, node: NodeId, part: Part, st: Rc<ComputedStyle>) -> u32 {
        let (kind, flags) = classify_display(&st, false);
        let mut x = self.new_box(Some(node), part, kind, st.clone());
        x.flags = flags;
        let b = self.alloc(x);
        let kids = self.content_boxes(src, node, &st);
        self.leave(b, kids);
        b
    }

    fn content_boxes(&mut self, src: Source, node: NodeId, st: &Rc<ComputedStyle>) -> Vec<u32> {
        let Content::Items(items) = &st.misc.content else {
            return Vec::new();
        };
        let mut kids = Vec::new();
        for item in items.iter() {
            let text: Rc<str> = match item {
                ContentItem::Text(t) => t.clone(),
                ContentItem::Attr(a, fallback) => src.doc.attr(node, a).map_or_else(|| fallback.clone(), Into::into),
                ContentItem::Image(Image::Url(u)) => {
                    let n = src.repl.image_size(u).unwrap_or(NaturalSize::fixed(0.0, 0.0));
                    kids.push(self.image_box(node, st, n));
                    continue;
                }
                ContentItem::Image(_) => continue,
                _ => {
                    let b = self.pending_text(node, st.clone());
                    self.generated.add(node, b, item.clone());
                    kids.push(b);
                    continue;
                }
            };
            let mut n = text.len().min(MAX_GENERATED);
            while !text.is_char_boundary(n) {
                n -= 1;
            }
            if n > 0 {
                let text = if n < text.len() { text[..n].into() } else { text };
                kids.push(self.text_box(node, text, st.clone()));
            }
        }
        kids
    }

    fn marker_box(&mut self, src: Source, node: NodeId, item: &ComputedStyle, st: Rc<ComputedStyle>) -> Option<u32> {
        let inh = &item.inherited;
        let image = match &inh.list_style_image {
            Image::Url(u) => src.repl.image_size(u),
            _ => None,
        };
        let generated = matches!(st.misc.content, Content::Items(_));
        let nothing = inh.list_style_type == ListStyleType::None && image.is_none() && !generated;
        if st.misc.content == Content::None || nothing {
            return None;
        }
        let outside = inh.list_style_position == ListStylePosition::Outside;
        let placed = if outside { MARKER_OUT | BFC } else { INLINE_LEVEL };
        let symbol = matches!(&inh.list_style_type, ListStyleType::Named(n) if matches!(
            &*n.0, "disc" | "circle" | "square"
        ));
        // Los espacios del sufijo se conservan.
        let mut s = (*st).clone();
        let text = Rc::make_mut(&mut s.text);
        text.white_space_collapse = WhiteSpaceCollapse::Preserve;
        text.text_wrap_mode = TextWrapMode::Nowrap;
        let st = Rc::new(s);
        let drawn = symbol && image.is_none() && !generated;
        let kind = match (drawn, outside) {
            (true, _) => Kind::Symbol,
            (_, true) => Kind::Block,
            _ => Kind::Inline,
        };
        let mut x = self.new_box(Some(node), Part::Marker, kind, st.clone());
        x.flags = placed;
        let b = self.alloc(x);
        let kids = if drawn {
            Vec::new()
        } else if generated {
            self.content_boxes(src, node, &st)
        } else if let Some(n) = image {
            vec![self.image_box(node, &st, n)]
        } else {
            let k = self.pending_text(node, st);
            self.generated.add_marker(node, k, inh.list_style_type.clone());
            vec![k]
        };
        self.leave(b, kids);
        Some(b)
    }

    // --- Cajas anonimas ---

    fn anon_style_of(&mut self, p: &Rc<ComputedStyle>) -> Rc<ComputedStyle> {
        if let Some((k, v)) = &self.anon_style
            && Rc::ptr_eq(k, p)
        {
            return v.clone();
        }
        let v = Rc::new(anonymous(p));
        self.anon_style = Some((p.clone(), v.clone()));
        v
    }

    fn anon(&mut self, host: u32, kind: Kind, flags: u32, kids: &[u32]) -> u32 {
        let (node, st) = (self.b(host).node, self.b(host).style.clone());
        let style = self.anon_style_of(&st);
        let mut x = self.new_box(node, Part::Anonymous, kind, style);
        x.flags = flags;
        (x.host, x.parent) = (host, host);
        let b = self.alloc(x);
        self.arrange(b, kids);
        b
    }

    /// Construye `flow` o `seq` de una caja a partir de sus hijos directos.
    fn arrange(&mut self, b: u32, kids: &[u32]) {
        let old_flow = std::mem::take(&mut self.bm(b).flow);
        let mut old_anon: HashMap<Seq, u32> = HashMap::new();
        for &c in &old_flow {
            if self.b(c).is(FREE) || !self.is_wrapper(c, b) {
                continue;
            }
            match self.b(c).seq.first() {
                Some(&s) if self.b(c).kind == Kind::Block && !self.b(c).is(CELL) => {
                    old_anon.insert(s, c);
                }
                _ => self.free_subtree(c),
            }
        }
        let mut flow = Vec::new();
        match self.b(b).kind {
            Kind::Flex | Kind::Grid => self.arrange_items(b, kids, &mut flow, &mut old_anon),
            Kind::Table | Kind::RowGroup | Kind::Row | Kind::ColGroup => {
                self.arrange_table(b, kids, &mut flow);
            }
            Kind::Block if kids.iter().any(|&c| self.table_part(c)) => {
                let kids = self.wrap_orphans(b, kids);
                self.arrange_block(b, &kids, &mut flow, &mut old_anon);
            }
            Kind::Block => self.arrange_block(b, kids, &mut flow, &mut old_anon),
            _ => {}
        }
        for (_, c) in old_anon {
            self.free_subtree(c);
        }
        for &c in &flow {
            self.bm(c).host = b;
        }
        self.bm(b).flow = flow.into();
        self.summarize(b);
    }

    fn table_part(&self, c: u32) -> bool {
        let x = self.b(c);
        !x.is(FLOAT | OOF) && (matches!(x.kind, Kind::RowGroup | Kind::Row | Kind::Col | Kind::ColGroup) || x.is(CELL | CAPTION))
    }

    /// Texto solo de espacios que se colapsan.
    fn blank_text(&self, c: u32) -> bool {
        let x = self.b(c);
        x.kind == Kind::Text && x.is(EMPTY)
    }

    /// Envuelve en una tabla anonima las partes de tabla sueltas.
    fn wrap_orphans(&mut self, b: u32, kids: &[u32]) -> Vec<u32> {
        let mut out: Vec<u32> = Vec::new();
        let mut run: Vec<u32> = Vec::new();
        let mut blanks: Vec<u32> = Vec::new();
        for &c in kids {
            if self.table_part(c) {
                run.append(&mut blanks);
                run.push(c);
            } else if !run.is_empty() && self.blank_text(c) {
                blanks.push(c);
            } else {
                if !run.is_empty() {
                    out.push(self.anon(b, Kind::Table, BFC, &run));
                    run.clear();
                }
                out.append(&mut blanks);
                out.push(c);
            }
        }
        if !run.is_empty() {
            out.push(self.anon(b, Kind::Table, BFC, &run));
        }
        out.append(&mut blanks);
        out
    }

    fn arrange_table(&mut self, b: u32, kids: &[u32], flow: &mut Vec<u32>) {
        let kind = self.b(b).kind;
        let proper = |t: &Self, c: u32| {
            let x = t.b(c);
            match kind {
                _ if x.is(OOF) => true,
                _ if x.is(FLOAT) => false,
                Kind::Table => t.table_part(c) && !x.is(CELL),
                Kind::RowGroup => x.kind == Kind::Row,
                Kind::Row => x.is(CELL),
                _ => x.kind == Kind::Col,
            }
        };
        let (wrap, wrap_flags) = match kind {
            Kind::Row => (Kind::Block, CELL | BFC),
            Kind::ColGroup => {
                flow.extend(kids.iter().copied().filter(|&c| proper(self, c)));
                return;
            }
            _ => (Kind::Row, 0),
        };
        // Los espacios sueltos entre partes de una tabla no cuentan.
        let mut run: Vec<u32> = Vec::new();
        for &c in kids {
            if proper(self, c) {
                if !run.is_empty() {
                    flow.push(self.anon(b, wrap, wrap_flags, &run));
                    run.clear();
                }
                flow.push(c);
            } else if !self.blank_text(c) {
                run.push(c);
            }
        }
        if !run.is_empty() {
            flow.push(self.anon(b, wrap, wrap_flags, &run));
        }
    }

    fn arrange_items(&mut self, b: u32, kids: &[u32], flow: &mut Vec<u32>, old: &mut HashMap<Seq, u32>) {
        let mut run: Vec<u32> = Vec::new();
        for &c in kids.iter().chain(&[NONE]) {
            let inline = c != NONE && !self.b(c).is(OOF) && matches!(self.b(c).kind, Kind::Text | Kind::Br | Kind::Wbr | Kind::Inline);
            if inline {
                run.push(c);
                continue;
            }
            // Como en CSS, un tramo de texto de un contenedor flex o grid que solo tiene espacios en
            // blanco no se pinta aunque `white-space` los conserve (las plantillas de YouTube dejan
            // saltos de linea en elementos con `white-space: pre`, que si no ocupan varias lineas).
            if run.iter().any(|&r| !self.blank_text(r) && !(self.b(r).kind == Kind::Text && self.b(r).is(BLANK))) {
                let mut pieces = Vec::new();
                self.collect(b, &run, &mut pieces);
                let seq = pieces.into_iter().filter_map(|p| if let Piece::Inline(s) = p { Some(s) } else { None }).collect();
                flow.push(self.seq_box(b, seq, BFC | ITEM, old));
            }
            run.clear();
            if c != NONE && !self.b(c).is(MARKER_OUT) {
                let x = self.bm(c);
                if !x.is(OOF) {
                    x.flags = (x.flags | BFC | ITEM) & !(FLOAT | EMPTY);
                }
                flow.push(c);
            }
        }
    }

    fn arrange_block(&mut self, b: u32, kids: &[u32], flow: &mut Vec<u32>, old: &mut HashMap<Seq, u32>) {
        let mut kids = kids;
        if let Some(&m) = kids.first()
            && self.b(m).is(MARKER_OUT)
        {
            flow.push(m);
            kids = &kids[1..];
        }
        let mut pieces = Vec::new();
        self.collect(b, kids, &mut pieces);
        let mut run: Vec<Seq> = Vec::new();
        if !pieces.iter().any(|p| matches!(p, Piece::Block(_))) {
            run.extend(pieces.iter().filter_map(|p| match p {
                Piece::Inline(s) => Some(*s),
                Piece::Block(_) => None,
            }));
            if self.has_content(&run) {
                self.set_seq(b, run, true);
            } else {
                self.set_seq(b, Vec::new(), false);
                flow.extend(run.iter().filter(|s| s.kind != SeqKind::Text).map(|s| s.bx));
            }
            return;
        }
        self.set_seq(b, Vec::new(), false);
        pieces.push(Piece::Block(NONE));
        for p in pieces {
            let c = match p {
                Piece::Inline(s) => {
                    run.push(s);
                    continue;
                }
                Piece::Block(c) => c,
            };
            if self.has_content(&run) {
                flow.push(self.seq_box(b, std::mem::take(&mut run), 0, old));
            } else {
                flow.extend(run.drain(..).filter(|s| s.kind != SeqKind::Text).map(|s| s.bx));
            }
            if c != NONE {
                flow.push(c);
            }
        }
    }

    /// La secuencia tiene algo mas que flotados, absolutos y espacios colapsables.
    fn has_content(&self, run: &[Seq]) -> bool {
        run.iter().any(|s| match s.kind {
            SeqKind::Float | SeqKind::Oof => false,
            SeqKind::Text => !self.blank_text(s.bx),
            _ => true,
        })
    }

    /// Caja anonima con lineas; reutiliza la anterior si su contenido no cambio.
    fn seq_box(&mut self, host: u32, seq: Vec<Seq>, flags: u32, old: &mut HashMap<Seq, u32>) -> u32 {
        let st = self.b(host).style.clone();
        let style = self.anon_style_of(&st);
        let b = match seq.first().and_then(|s| old.remove(s)) {
            Some(b) => {
                let x = self.bm(b);
                if x.style.font != style.font || x.style.text != style.text {
                    (x.inline, x.cache) = (None, None);
                }
                x.style = style;
                x.flags = flags;
                b
            }
            None => {
                let mut x = self.new_box(self.b(host).node, Part::Anonymous, Kind::Block, style);
                x.flags = flags;
                self.alloc(x)
            }
        };
        (self.bm(b).host, self.bm(b).parent) = (host, host);
        self.set_seq(b, seq, true);
        self.summarize(b);
        b
    }

    fn set_seq(&mut self, b: u32, seq: Vec<Seq>, ifc: bool) {
        use SeqKind as K;
        let stamp = self.stamp;
        for s in &seq {
            self.bm(s.bx).host = b;
        }
        let content = |k| matches!(k, K::Text | K::Open | K::Reopen | K::Atomic | K::Break);
        let touched = seq.iter().any(|s| content(s.kind) && self.b(s.bx).touched == stamp);
        // Dentro de estas cajas puede haber cambiado algo sin que cambie el texto. Las fuera de
        // flujo cuentan porque las puede contener una caja en linea de aqui.
        let inner = seq.iter().any(|s| matches!(s.kind, K::Atomic | K::Float | K::Oof) && self.b(s.bx).cache.is_none());
        let x = self.bm(b);
        let keep = *x.seq == *seq && x.touched != stamp && !touched;
        if !keep {
            x.inline = None;
        }
        if !keep || inner {
            x.cache = None;
        }
        x.seq = seq.into();
        x.flags = if ifc { x.flags | IFC } else { x.flags & !IFC };
    }

    /// Recorre el contenido en linea de `b` (con pila propia) y anota sus piezas. Un bloque
    /// dentro de una caja en linea la parte en dos.
    fn collect(&mut self, b: u32, kids: &[u32], out: &mut Vec<Piece>) {
        let inline = |kind, bx| Piece::Inline(Seq { kind, bx });
        // (caja en linea, siguiente hijo)
        let mut open: Vec<(u32, usize)> = Vec::new();
        let mut i = 0;
        loop {
            let c = match open.last_mut() {
                Some((p, n)) => {
                    let (p, k) = (*p, *n);
                    *n += 1;
                    match self.b(p).raw.get(k) {
                        Some(&c) => c,
                        None => {
                            out.push(inline(SeqKind::Close, p));
                            open.pop();
                            continue;
                        }
                    }
                }
                None => match kids.get(i) {
                    Some(&c) => {
                        i += 1;
                        c
                    }
                    None => break,
                },
            };
            self.bm(c).host = b;
            let x = self.b(c);
            let kind = match x.kind {
                _ if x.is(OOF) => SeqKind::Oof,
                _ if x.is(FLOAT) => SeqKind::Float,
                Kind::Inline => {
                    out.push(inline(SeqKind::Open, c));
                    open.push((c, 0));
                    continue;
                }
                Kind::Text => SeqKind::Text,
                Kind::Br => SeqKind::Break,
                Kind::Wbr => SeqKind::Wbr,
                _ if x.is(INLINE_LEVEL) => SeqKind::Atomic,
                _ if !open.is_empty() && self.table_part(c) => {
                    // Parte de tabla suelta dentro de una caja en linea.
                    let t = self.anon(b, Kind::Table, BFC | INLINE_LEVEL, &[c]);
                    out.push(inline(SeqKind::Atomic, t));
                    continue;
                }
                _ => {
                    out.extend(open.iter().rev().map(|o| inline(SeqKind::Suspend, o.0)));
                    out.push(Piece::Block(c));
                    out.extend(open.iter().map(|o| inline(SeqKind::Reopen, o.0)));
                    continue;
                }
            };
            out.push(inline(kind, c));
        }
    }

    /// Calcula los indicadores que dependen de los hijos.
    fn summarize(&mut self, b: u32) {
        let x = self.b(b);
        let atomic = x.seq.iter().filter(|s| matches!(s.kind, SeqKind::Atomic | SeqKind::Float)).map(|s| s.bx);
        let pct = x.flow.iter().copied().chain(atomic).any(|c| {
            let c = self.b(c);
            !c.is(OOF) && (pct_height(&c.style) || (c.part == Part::Anonymous && c.is(PCT_KIDS)))
        });
        let empty = !x.is(BFC)
            && x.kind == Kind::Block
            && collapses_through(&x.style)
            && x.flow.iter().all(|&c| {
                let c = self.b(c);
                c.is(OOF | FLOAT | EMPTY) && !c.is(MARKER_OUT)
            })
            && x.seq.iter().all(|q| self.weightless(q))
            && !self.clears_own_float(&x.flow);
        let mut f = x.flags & !(PCT_KIDS | EMPTY);
        f |= if pct { PCT_KIDS } else { 0 } | if empty { EMPTY } else { 0 };
        self.bm(b).flags = f;
    }

    /// Algun hijo baja por debajo de un flotado anterior, asi que la caja tiene alto.
    fn clears_own_float(&self, flow: &[u32]) -> bool {
        let mut floats = false;
        flow.iter().any(|&c| {
            let c = self.b(c);
            floats |= c.is(FLOAT);
            floats && !c.is(FLOAT | OOF) && c.style.layout.clear != Clear::None
        })
    }

    /// El elemento de la secuencia no llega a crear una linea.
    fn weightless(&self, q: &Seq) -> bool {
        let x = self.b(q.bx);
        match q.kind {
            SeqKind::Text => x.is(EMPTY),
            SeqKind::Open | SeqKind::Close => no_inline_edges(&x.style),
            SeqKind::Reopen | SeqKind::Suspend | SeqKind::Float | SeqKind::Oof => true,
            SeqKind::Break | SeqKind::Wbr | SeqKind::Atomic => false,
        }
    }

    /// Cajas vivas y bytes aproximados que ocupa el arbol.
    pub fn memory(&self) -> (usize, usize) {
        let mut bytes = self.boxes.capacity() * size_of::<LBox>() + self.slots.capacity() * size_of::<Option<Slot>>();
        for b in &self.boxes {
            bytes += (b.raw.len() + b.flow.len()) * 4 + b.seq.len() * size_of::<Seq>();
            if let Some(i) = &b.inline {
                bytes += i.bytes();
            }
            if let Some(c) = &b.cache {
                bytes += size_of::<Cache>() + (c.open.capacity() + c.fixed.capacity()) * size_of::<(Constraint, u32)>();
            }
        }
        (self.boxes.len() - self.free.len(), bytes)
    }
}
