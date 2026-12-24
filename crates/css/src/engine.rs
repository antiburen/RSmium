//! Motor de estilos: mantiene las hojas, calcula el estilo de cada elemento y recalcula solo
//! lo afectado por cada cambio. Todos los recorridos del arbol usan pilas explicitas.

use crate::cascade::{AnimatedCustom, Applied, CascadeEnv, ElementInput, Scratch, cascade};
use crate::color::AbsColor;
use crate::context::ElementCx;
use crate::custom::CustomMap;
use crate::declaration::{DeclarationBlock, ParseOptions};
use crate::device::Device;
use crate::hints::{picks_by_media, picture_of, presentational_hints};
use crate::limits::*;
use crate::matching::{ElementState, MatchContext, Names, SIB_ADJACENT, SIB_BACKWARD, SIB_FORWARD, StateFlags, VisitedMode};
use crate::media::ContainerCondition;
use crate::properties::{ComputedStyle, Font, PropertyValue};
use crate::registered::{Registration, Registry, UrlResolver};
use crate::scope::{RootCache, Scopes};
use crate::selector::PseudoElement;
use crate::stylesheet::{FontFaceRule, KeyframesRule, StyleSheet};
use crate::stylist::*;
use crate::util::{FastHasher, FastMap};
use crate::values::*;
use rsm_dom::{Attribute, Document, Element, Namespace, NodeId, QuirksMode};
use std::cell::{Cell, RefCell};
use std::collections::hash_map::Entry;
use std::collections::{HashMap, HashSet, VecDeque};
use std::fmt::Write as _;
use std::hash::{BuildHasher, Hasher};
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct SheetId(u32);

/// Cifras de una pasada de [`StyleEngine::restyle`].
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct RestyleStats {
    /// Elementos cuyo estilo se recalculo.
    pub elements: usize,
    /// De ellos, cuantos reutilizaron un estilo ya calculado para las mismas declaraciones.
    pub shared: usize,
    /// Selectores comparados tras pasar los indices y el filtro de ancestros.
    pub selectors_tested: usize,
    /// Reglas que se aplicaron.
    pub rules_matched: usize,
}

/// Un pseudoelemento y su estilo.
type PseudoStyle = (PseudoElement, Rc<ComputedStyle>);

/// Los estilos de pseudoelementos de un momento dado, de todo el documento.
pub type PriorPseudos = Box<FastMap<(NodeId, PseudoElement), Rc<ComputedStyle>>>;

struct ElementData {
    style: Rc<ComputedStyle>,
    /// Con valores animados propios o heredados, el estilo sin ellos (el "base computed style"
    /// de Blink): lo que miran las animaciones y transiciones para empezar, y sobre lo que se
    /// resuelven sus fotogramas clave. Se calcula en la misma pasada que `style`.
    base: Option<Rc<ComputedStyle>>,
    /// Estilo con los enlaces visitados a la vista. Solo sirve para pintar colores.
    visited: Option<Rc<ComputedStyle>>,
    pseudos: Vec<PseudoStyle>,
    /// Como `base`, el de cada pseudoelemento que lo tenga distinto o este animado. Aparte, y
    /// casi siempre sin nada: una porcion, para engordar poco cada elemento.
    pseudo_base: Box<[PseudoStyle]>,
    stamp: u32,
    /// En esa pasada se recalculo tambien todo su subarbol.
    forced: bool,
    /// Tomo del padre algo que no se hereda: se recalcula aunque solo cambie eso del padre.
    parent_dep: bool,
    /// Variables heredadas que usan el elemento, sus pseudoelementos o su estilo de visitado
    var_refs: crate::custom::VarRefs,
    /// Sus variables propias, para rehacer su mapa sobre otro del padre sin pasar por la cascada.
    own_vars: Option<crate::cascade::OwnVars>,
    /// Propiedades independientes que declaran el elemento, sus pseudoelementos o su estilo de
    /// visitado ([`crate::cascade::INDEPENDENT`]).
    declared_indep: u8,
}

/// Colores con los que se pinta un elemento que esta dentro de un enlace visitado. No deben
/// llegar nunca a los scripts.
#[derive(Clone, Debug, PartialEq)]
pub struct VisitedColors {
    pub color: AbsColor,
    pub background_color: AbsColor,
    pub border_colors: [AbsColor; 4],
    pub outline_color: AbsColor,
    pub text_decoration_color: AbsColor,
    pub column_rule_color: AbsColor,
    pub caret_color: Option<AbsColor>,
}

struct CacheEntry {
    parent: Option<Rc<ComputedStyle>>,
    blocks: Vec<(Rc<DeclarationBlock>, bool)>,
    extra: u64,
    style: Rc<ComputedStyle>,
    parent_dep: bool,
    var_refs: crate::custom::VarRefs,
    own_vars: Option<crate::cascade::OwnVars>,
    declared_indep: u8,
}

/// Estilos ya calculados, por el conjunto de declaraciones aplicadas y el estilo del padre.
#[derive(Default)]
struct StyleCache {
    map: FastMap<u64, CacheEntry>,
    /// Ultimos estilos calculados desde cero: los nuevos comparten con ellos los grupos
    /// que resulten iguales.
    recent: VecDeque<Rc<ComputedStyle>>,
}

/// Estilos recientes con los que se comparan los grupos de cada estilo nuevo.
const RECENT_STYLES: usize = 16;

/// Los elementos HTML cuyo `display: contents` se computa como `none`, como en Chrome.
fn no_contents(e: &Element) -> bool {
    e.namespace == Namespace::Html
        && matches!(
            &*e.name.as_str(),
            "audio" | "br" | "canvas" | "embed" | "iframe" | "img" | "input" | "meter" | "object" | "progress" | "select" | "textarea" | "video" | "wbr"
        )
}

#[derive(Default)]
struct InlineCache {
    map: HashMap<Rc<str>, Rc<DeclarationBlock>>,
    bytes: usize,
}

impl InlineCache {
    fn get(&mut self, text: &str, quirks: bool) -> Rc<DeclarationBlock> {
        if let Some(b) = self.map.get(text) {
            return b.clone();
        }
        let block = Rc::new(DeclarationBlock::parse(text, &ParseOptions { quirks, base: None }));
        if self.map.len() >= MAX_CACHE_ENTRIES || self.bytes + text.len() > MAX_INLINE_CACHE_BYTES {
            self.map.clear();
            self.bytes = 0;
        }
        // Los textos enormes no se guardan.
        if text.len() <= MAX_INLINE_CACHE_BYTES / 64 {
            self.bytes += text.len();
            self.map.insert(text.into(), block.clone());
        }
        block
    }
}

#[derive(Default)]
struct Dirty {
    all: bool,
    /// `true` si hay que recalcular tambien los descendientes.
    nodes: FastMap<NodeId, bool>,
    /// Padres cuyos hijos ya se recorrieron por un cambio entre hermanos. Con `true` hubo
    /// mas de uno, y se marcan todos a la vez al calcular: asi, muchos cambios seguidos bajo
    /// un mismo padre no cuestan un recorrido cada uno.
    parents: FastMap<NodeId, bool>,
    /// Anclas de `:has()` de cuyo subarbol hay que marcar, al calcular, a los posibles sujetos:
    /// se recorre una vez por pasada aunque cambien muchas cosas debajo.
    has_anchors: FastMap<NodeId, ()>,
    /// Hermanos afectados de cuyo subarbol hay que marcar, al calcular, a los posibles sujetos.
    sibling_scans: FastMap<NodeId, ()>,
}

/// Hijos hasta los que un cambio entre hermanos los recorre en el acto en vez de agruparlo.
const FEW_CHILDREN: usize = 16;

/// Atributos `style` admitidos por la CSP: de cada elemento, un resumen de su texto (con clave
/// propia de este motor), no el texto, para que no ocupe lo que ocupan los atributos.
struct StyleGate {
    admitted: FastMap<NodeId, u64>,
    keys: std::hash::RandomState,
}

impl StyleGate {
    fn admits(&self, node: NodeId, text: &str) -> bool {
        self.admitted.get(&node).is_some_and(|h| *h == self.keys.hash_one(text))
    }
}

/// Estilos calculados de lo que no tiene caja que se guardan como mucho.
const MAX_LOOSE: usize = 8192;

/// Lo calculado al pedirlo de elementos sin caja (dentro de `display: none`): el estilo y el que
/// tendria sin animaciones. Sirve para no repetir los antepasados en cada consulta, y se vacia
/// con cualquier cambio de estilos o del documento.
#[derive(Default)]
struct Loose {
    /// Version del documento con la que se calcularon.
    version: u64,
    styles: FastMap<NodeId, (Rc<ComputedStyle>, Option<Rc<ComputedStyle>>)>,
}

pub struct StyleEngine {
    device: Device,
    loose: Loose,
    sheets: Vec<(SheetId, Rc<StyleSheet>, Origin)>,
    next_sheet: u32,
    /// El elemento que trae cada hoja: su padre es la raiz de sus `@scope` sin inicio.
    owners: FastMap<SheetId, NodeId>,
    implicit: ImplicitRoots,
    stylist: Option<Rc<Stylist>>,
    /// El indice anterior mientras falta rehacerlo por hojas cuyas reglas exigen nombres: sus
    /// dependencias siguen sirviendo para lo que cambie en el documento, porque al rehacerlo se
    /// marcan todos los elementos con esos nombres.
    stale: Option<Rc<Stylist>>,
    /// Tabla de antes y hojas de autor anadidas al final desde entonces, si no hubo otro cambio:
    /// basta con anadirle sus reglas en vez de rehacerla.
    appended: Option<(Rc<Stylist>, Vec<Rc<StyleSheet>>)>,
    /// Veces que la tabla se amplio en vez de rehacerse.
    grown: u32,
    stylist_quirks: bool,
    data: FastMap<NodeId, ElementData>,
    dirty: Dirty,
    cache: StyleCache,
    inline: InlineCache,
    containers: FastMap<NodeId, (f32, f32)>,
    animated: FastMap<NodeId, Rc<[PropertyValue]>>,
    animated_custom: FastMap<NodeId, Rc<[AnimatedCustom]>>,
    animated_pseudo: FastMap<(NodeId, PseudoElement), Animated>,
    /// Alguna hoja movia pseudoelementos en la ultima pasada, y los estilos que tenian antes de
    /// que la primera empezara a hacerlo.
    moved_pseudos: bool,
    prior_pseudos: Option<PriorPseudos>,
    /// Atributos de presentacion que pone el motor (los bordes arrastrados de un `<frameset>`).
    extra_hints: FastMap<NodeId, Vec<(&'static str, String)>>,
    /// Con la CSP del documento restringiendo los atributos `style`: el texto admitido de cada
    /// elemento. Solo se aplica ese; lo que nadie juzgo, no (ver [`StyleEngine::set_style_gate`]).
    style_gate: Option<StyleGate>,
    /// Se quitaron nodos: hay que olvidar los admitidos de los ya liberados.
    gate_sweep: bool,
    base: Rc<ComputedStyle>,
    stamp: u32,
    viewport_used: bool,
    /// Lo que las unidades de viewport descuentan en cada eje por las barras de la raiz.
    unit_inset: (f32, f32),
    needs_sweep: bool,
    /// Pasada actual y anterior de `restyle` (ver [`StyleEngine::restyle_generation`]).
    generation: u64,
    prev_generation: u64,
    /// Elementos recalculados o retirados en la ultima pasada; `None` si hay que mirar todos.
    restyled: Option<Vec<NodeId>>,
    /// Las ultimas pasadas que recalcularon algo: la generacion anterior a cada una y sus elementos
    /// (como `restyled`). Quien se salto alguna (el layout, tras una segunda pasada por las
    /// animaciones) puede seguir mirando solo esos en vez de todos.
    history: std::collections::VecDeque<(u64, Option<Rc<[NodeId]>>)>,
    /// Elementos retirados desde la ultima pasada; `None` si fueron demasiados.
    removed: Option<Vec<NodeId>>,
    /// Hojas de los arboles de sombra y las adoptadas por el documento.
    scoped: crate::shadow::Scoped,
    /// Hojas anadidas o retiradas desde la ultima pasada que solo pueden afectar a los
    /// elementos con alguno de estos nombres (ver [`sheet_subject_keys`]).
    sheet_keys: Option<crate::stylist::SheetKeys>,
    /// Padres cuyos hijos se compararon con reglas que dependen de los hermanos, con el sentido
    /// (`SIB_*` de `matching`). Como en Blink, insertar o quitar un hijo solo hace mirar a sus
    /// hermanos bajo estos padres: con una regla `li:last-child` en la hoja, anadir algo al
    /// `<body>` ya no recalcula todos sus hijos. Se acumulan (no se borran al dejar de cumplirse).
    sibling_parents: FastMap<NodeId, u8>,
    /// Las propiedades personalizadas registradas que valen ahora, y las de
    /// `CSS.registerProperty`.
    registry: Rc<Registry>,
    registered: Vec<Rc<Registration>>,
    url_resolver: Option<UrlResolver>,
    /// Cambio el dispositivo: el `media` de los `<source>` puede dar otra cosa y no esta entre
    /// las consultas de las hojas.
    sources_stale: bool,
}

/// Numeracion de las pasadas, comun a todos los motores para que no se confundan.
static NEXT_GENERATION: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(1);

/// Anade `node` a una lista de elementos, o la anula si se llena.
/// Pasadas que recuerda [`StyleEngine::restyled_after`].
const RESTYLE_HISTORY: usize = 4;

fn note(list: &mut Option<Vec<NodeId>>, node: NodeId) {
    if let Some(l) = list {
        if l.len() >= MAX_RESTYLED_LIST {
            *list = None;
        } else {
            l.push(node);
        }
    }
}

thread_local! {
    static UA_SHEETS: (Rc<StyleSheet>, Rc<StyleSheet>) = (
        Rc::new(StyleSheet::parse(include_str!("ua.css"), ParseOptions::default())),
        Rc::new(StyleSheet::parse(
            include_str!("quirks.css"),
            ParseOptions { quirks: true, base: None },
        )),
    );
}

/// Hoja de estilos del agente de usuario para HTML y su complemento para el modo quirks.
pub fn ua_stylesheets() -> (Rc<StyleSheet>, Rc<StyleSheet>) {
    UA_SHEETS.with(Clone::clone)
}

fn base_style(device: &Device, registry: &Registry) -> Rc<ComputedStyle> {
    let mut s = (*ComputedStyle::initial()).clone();
    s.set(PropertyValue::font_size(Length(device.default_font_size)));
    s.custom = registry.base().clone();
    Rc::new(s)
}

enum Work {
    Enter(NodeId, bool),
    /// Al padre solo le cambiaron variables o propiedades independientes y el elemento no
    /// depende de ellas mas que por herencia: las toma sin pasar por la cascada.
    Inherit(NodeId, InheritChange),
    Leave(NodeId),
}

struct Pass<'a> {
    doc: &'a Document,
    stylist: &'a Stylist,
    /// Reglas de cada arbol de sombra con hojas.
    scoped: &'a FastMap<NodeId, Rc<Stylist>>,
    /// Raices implicitas de los `@scope` sin inicio, por hoja: del documento y de cada arbol.
    implicit: &'a ImplicitRoots,
    scope_roots: RootCache,
    state: &'a dyn ElementState,
    cx: MatchContext<'a>,
    cx_visited: MatchContext<'a>,
    env: CascadeEnv<'a>,
    quirks: bool,
    cache: &'a mut StyleCache,
    inline: &'a mut InlineCache,
    urls: Option<&'a UrlResolver>,
    containers: &'a FastMap<NodeId, (f32, f32)>,
    /// Resultado de las condiciones relativas en esta pasada, por contenedor y condicion: evaluarlas
    /// vuelve a leer su texto.
    relative_results: RefCell<FastMap<(NodeId, usize), bool>>,
    /// Se aplican las reglas de `@starting-style`, y si alguna alcanzo al elemento.
    starting: bool,
    matched_starting: bool,
    animated: &'a FastMap<NodeId, Rc<[PropertyValue]>>,
    animated_custom: &'a FastMap<NodeId, Rc<[AnimatedCustom]>>,
    animated_pseudo: &'a FastMap<(NodeId, PseudoElement), Animated>,
    /// Una declaracion de mas sobre un pseudoelemento (un fotograma clave que se resuelve).
    pseudo_extra: Option<(PseudoElement, Rc<DeclarationBlock>)>,
    extra_hints: &'a FastMap<NodeId, Vec<(&'static str, String)>>,
    style_gate: &'a Option<StyleGate>,
    filter: AncestorFilter,
    use_filter: bool,
    scratch: Scratch,
    candidates: Vec<u32>,
    /// Reglas que cumple el elemento: pseudoelemento, indice, reglas de las que sale,
    /// profundidad de su arbol (contexto de encapsulado) y cercania de la raiz de su `@scope`.
    matched: Vec<(Option<PseudoElement>, u32, &'a Stylist, u8, u32)>,
    root_font: Option<Rc<Font>>,
    /// La de la raiz sin sus animaciones, si es otra: la que valen los `rem` del estilo base.
    root_base_font: Option<Rc<Font>>,
    stats: RestyleStats,
    names: Names,
}

/// Los valores que las animaciones imponen a un pseudoelemento.
#[derive(Clone, Default)]
struct Animated {
    values: Option<Rc<[PropertyValue]>>,
    custom: Option<Rc<[AnimatedCustom]>>,
}

/// Estilos de los que hereda un elemento.
#[derive(Clone, Default)]
struct ParentStyles {
    style: Option<Rc<ComputedStyle>>,
    /// Su estilo sin valores animados, si tiene alguno propio o heredado.
    base: Option<Rc<ComputedStyle>>,
    visited: Option<Rc<ComputedStyle>>,
}

/// Que reglas de un arbol se prueban con un elemento.
#[derive(Clone, Copy, PartialEq, Eq)]
enum RuleSet {
    /// Las del propio arbol del elemento.
    Own,
    /// Solo las de agente de usuario y usuario (elementos en arboles de sombra).
    NotAuthor,
    /// `:host` del arbol de sombra del elemento.
    Host,
    /// `::slotted()` del arbol del slot que lo recibe.
    Slotted,
    /// `::part()` del arbol del anfitrion.
    Part,
}

/// Raices de los `@scope` sin inicio, por posicion de la hoja en su tabla de reglas.
#[derive(Default)]
struct ImplicitRoots {
    document: Vec<Option<NodeId>>,
    shadow: FastMap<NodeId, Vec<Option<NodeId>>>,
}

/// La raiz de un `@scope` sin inicio en la hoja que trae `owner`: su padre o, al principio de un
/// arbol de sombra, el anfitrion.
pub fn implicit_scope_root(doc: &Document, owner: NodeId) -> Option<NodeId> {
    let parent = doc.get(owner)?.parent()?;
    if doc.element(parent).is_some() { Some(parent) } else { doc.shadow_host(parent) }
}

impl ImplicitRoots {
    /// Las de las hojas del arbol de sombra `shadow`, o las del documento.
    fn of(&self, shadow: Option<NodeId>) -> &[Option<NodeId>] {
        match shadow {
            None => &self.document,
            Some(root) => self.shadow.get(&root).map_or(&[], |v| v),
        }
    }
}

/// Si la contencion de tamano tiene efecto en una caja con este `display` (css-contain): no la
/// tiene en tablas y sus partes, en cajas en linea ni sin caja.
fn takes_size_containment(s: &ComputedStyle) -> bool {
    use Display::*;
    !matches!(
        s.layout.display,
        Contents
            | Inline
            | Table
            | InlineTable
            | TableRow
            | TableRowGroup
            | TableHeaderGroup
            | TableFooterGroup
            | TableCell
            | TableColumn
            | TableColumnGroup
            | Ruby
            | RubyText
    )
}

/// Reglas de un arbol que se prueban con un elemento.
struct Scope<'a> {
    stylist: &'a Stylist,
    shadow: Option<NodeId>,
    depth: u8,
    set: RuleSet,
}

impl<'a> Pass<'a> {
    /// Si el contenedor de `node` que pide `condition` la cumple.
    fn container_matches(&self, data: &FastMap<NodeId, ElementData>, node: NodeId, condition: &ContainerCondition) -> bool {
        let Some((container, width, height, vertical)) = self.container(data, node, condition.name.as_deref()) else { return false };
        if !condition.is_relative() {
            return condition.matches(width, height, vertical);
        }
        let key = (container, std::ptr::from_ref(condition) as usize);
        if let Some(&ok) = self.relative_results.borrow().get(&key) {
            return ok;
        }
        let Some(font) = data.get(&container).map(|d| &d.style.font) else { return false };
        let outer = self.container(data, container, None);
        let cx = ElementCx {
            device: self.env.device,
            font,
            root_font: self.root_font.as_ref().unwrap_or(font),
            parent_font: font,
            vertical,
            dark: false,
            monospace: false,
            viewport_used: Cell::new(false),
            container: outer.map_or((None, None), |c| (c.1, c.2)),
        };
        let ok = condition.matches_in(&cx, width, height, vertical);
        self.env.viewport_used.set(self.env.viewport_used.get() || cx.viewport_used.get());
        self.relative_results.borrow_mut().insert(key, ok);
        ok
    }

    /// Contenedor de consultas mas cercano con ese nombre: cual, su ancho, su alto y si su eje en
    /// linea es vertical.
    fn container(&self, data: &FastMap<NodeId, ElementData>, node: NodeId, name: Option<&str>) -> Option<(NodeId, Option<f32>, Option<f32>, bool)> {
        for a in self.doc.ancestors(node) {
            let Some(d) = data.get(&a) else { continue };
            let l = &d.style.layout;
            if l.container_type == ContainerType::Normal || name.is_some_and(|n| !l.container_name.0.iter().any(|c| &*c.0 == n)) {
                continue;
            }
            let size = self.containers.get(&a);
            let vertical = d.style.is_vertical();
            // Con `inline-size` solo se conoce el eje en linea.
            let both = l.container_type == ContainerType::Size;
            let w = size.map(|s| s.0).filter(|_| both || !vertical);
            let h = size.map(|s| s.1).filter(|_| both || vertical);
            if !takes_size_containment(&d.style) {
                return Some((a, None, None, vertical));
            }
            return Some((a, w, h, vertical));
        }
        None
    }

    fn match_rules(&mut self, data: &FastMap<NodeId, ElementData>, node: NodeId, e: &Element, visited: bool) {
        self.matched.clear();
        let doc = self.doc;
        if !doc.has_shadow_trees() {
            return self.match_set(data, node, e, visited, Scope { stylist: self.stylist, shadow: None, depth: 0, set: RuleSet::Own });
        }
        let own = doc.containing_shadow_root(node);
        let own_depth = own.map_or(0, |r| crate::shadow::tree_depth(doc, r));
        match own {
            None => self.match_set(data, node, e, visited, Scope { stylist: self.stylist, shadow: None, depth: 0, set: RuleSet::Own }),
            Some(r) => {
                self.match_set(data, node, e, visited, Scope { stylist: self.stylist, shadow: None, depth: own_depth, set: RuleSet::NotAuthor });
                if let Some(st) = self.scoped.get(&r) {
                    self.match_set(data, node, e, visited, Scope { stylist: st, shadow: Some(r), depth: own_depth, set: RuleSet::Own });
                }
            }
        }
        if let Some(r) = doc.shadow_root(node)
            && let Some(st) = self.scoped.get(&r)
        {
            self.match_set(data, node, e, visited, Scope { stylist: st, shadow: Some(r), depth: own_depth.saturating_add(1), set: RuleSet::Host });
        }
        let mut slot = doc.assigned_slot(node);
        for _ in 0..MAX_SELECTOR_DEPTH {
            let Some(sl) = slot else { break };
            let r = doc.root_of(sl);
            if let Some(st) = self.scoped.get(&r) {
                let d = crate::shadow::tree_depth(doc, r);
                self.match_set(data, node, e, visited, Scope { stylist: st, shadow: Some(r), depth: d, set: RuleSet::Slotted });
            }
            slot = doc.assigned_slot(sl);
        }
        if let Some(r) = own
            && e.attr("part").is_some()
            && let Some(h) = doc.shadow_host(r)
        {
            let t = doc.root_of(h);
            let d = own_depth.saturating_sub(1);
            if t == doc.root() {
                self.match_set(data, node, e, visited, Scope { stylist: self.stylist, shadow: None, depth: d, set: RuleSet::Part });
            } else if let Some(st) = self.scoped.get(&t) {
                self.match_set(data, node, e, visited, Scope { stylist: st, shadow: Some(t), depth: d, set: RuleSet::Part });
            }
        }
    }

    fn match_set(&mut self, data: &FastMap<NodeId, ElementData>, node: NodeId, e: &Element, visited: bool, scope: Scope<'a>) {
        let Scope { stylist, shadow, depth, set } = scope;
        match set {
            RuleSet::Own | RuleSet::NotAuthor => stylist.candidates(e, self.names, &mut self.candidates),
            RuleSet::Host => self.candidates.clone_from(&stylist.host_rules),
            RuleSet::Slotted => self.candidates.clone_from(&stylist.slotted_rules),
            RuleSet::Part => self.candidates.clone_from(&stylist.part_rules),
        }
        let cx = if visited { &self.cx_visited } else { &self.cx };
        cx.set_shadow_scope(shadow);
        self.scope_roots.clear();
        for &i in &self.candidates {
            let rule = &stylist.rules[i as usize];
            if set == RuleSet::NotAuthor && rule.origin == Origin::Author {
                continue;
            }
            if self.use_filter && !self.filter.may_match(&rule.hashes) {
                continue;
            }
            if rule.starting && !self.starting {
                continue;
            }
            if rule.container != 0 {
                let chain = &stylist.containers[rule.container as usize];
                if !chain.iter().all(|c| self.container_matches(data, node, c)) {
                    continue;
                }
            }
            self.stats.selectors_tested += 1;
            let proximity = if rule.scope == 0 {
                if !cx.matches(rule.selector(), node) {
                    continue;
                }
                0
            } else {
                let implicit = self.implicit.of(shadow);
                match (Scopes { cx, defs: &stylist.scopes, implicit }).matches(&mut self.scope_roots, rule, node) {
                    Some(hops) => u32::MAX - hops,
                    None => continue,
                }
            };
            self.matched_starting |= rule.starting;
            self.matched.push((rule.pseudo, i, stylist, depth, proximity));
        }
        cx.set_shadow_scope(None);
    }

    fn applied(&self, pseudo: Option<PseudoElement>, extra: &[Applied]) -> Vec<Applied> {
        let mut list: Vec<Applied> = extra.to_vec();
        for &(p, i, stylist, depth, proximity) in &self.matched {
            let rule = &stylist.rules[i as usize];
            // Las de `::cue(...)` son de los trozos de un subtitulo ([`StyleEngine::cue_style`]).
            if p != pseudo || rule.selector().cue.is_some() {
                continue;
            }
            Self::apply(&mut list, rule, depth, proximity);
        }
        Applied::sort(&mut list);
        list
    }

    fn apply(list: &mut Vec<Applied>, rule: &Rule, depth: u8, proximity: u32) {
        for important in [false, true] {
            if if important { rule.has_important } else { rule.has_normal } {
                list.push(Applied {
                    block: rule.block.clone(),
                    important,
                    origin: rule.origin,
                    layer: rule.layer,
                    specificity: rule.specificity,
                    proximity,
                    order: rule.order,
                    attached: false,
                    depth,
                });
            }
        }
    }

    fn style_from(&mut self, applied: &[Applied], input: &ElementInput, visited: bool) -> Rc<ComputedStyle> {
        let root_size = input.root_font.map_or(0, |f| f.font_size.0.to_bits());
        let bits = |v: Option<f32>| v.map_or(u64::MAX, |v| u64::from(v.to_bits()));
        let extra = u64::from(root_size)
            ^ (u64::from(input.pseudo) << 32)
            ^ (u64::from(visited) << 33)
            ^ bits(input.container.0).rotate_left(34)
            ^ bits(input.container.1).rotate_left(17);
        let mut h = FastHasher::default();
        h.write_usize(input.parent.map_or(0, |p| Rc::as_ptr(p) as usize));
        h.write_u64(extra);
        for a in applied {
            h.write_usize(Rc::as_ptr(&a.block) as usize);
            h.write_u8(a.important.into());
        }
        let key = h.finish();
        let cacheable = input.animated.is_none() && input.animated_custom.is_none();
        if cacheable
            && let Some(e) = self.cache.map.get(&key)
            && e.extra == extra
            && e.parent.as_ref().map(Rc::as_ptr) == input.parent.map(Rc::as_ptr)
            && e.blocks.len() == applied.len()
            && e.blocks.iter().zip(applied).all(|(b, a)| Rc::ptr_eq(&b.0, &a.block) && b.1 == a.important)
        {
            self.stats.shared += 1;
            self.scratch.parent_dep = e.parent_dep;
            self.scratch.var_refs = e.var_refs.clone();
            self.scratch.own_vars = e.own_vars.clone();
            self.scratch.declared_indep = e.declared_indep;
            return e.style.clone();
        }
        let mut style = cascade(applied, input, &self.env, &mut self.scratch);
        for recent in &self.cache.recent {
            style.share_groups(recent);
        }
        let style = Rc::new(style);
        if self.cache.recent.len() >= RECENT_STYLES {
            self.cache.recent.pop_front();
        }
        self.cache.recent.push_back(style.clone());
        if cacheable {
            if self.cache.map.len() >= MAX_CACHE_ENTRIES {
                self.cache.map.clear();
            }
            let entry = CacheEntry {
                parent: input.parent.cloned(),
                blocks: applied.iter().map(|a| (a.block.clone(), a.important)).collect(),
                extra,
                style: style.clone(),
                parent_dep: self.scratch.parent_dep,
                var_refs: self.scratch.var_refs.clone(),
                own_vars: self.scratch.own_vars.clone(),
                declared_indep: self.scratch.declared_indep,
            };
            self.cache.map.insert(key, entry);
        }
        style
    }

    /// Calcula el estilo de un elemento y de sus pseudoelementos.
    fn compute(
        &mut self,
        data: &FastMap<NodeId, ElementData>,
        node: NodeId,
        e: &Element,
        parents: &ParentStyles,
        extra_block: Option<&Rc<DeclarationBlock>>,
    ) -> ElementData {
        self.stats.elements += 1;
        // Declaraciones propias del elemento: atributos de presentacion y `style`.
        let mut own: Vec<Applied> = Vec::new();
        let own_depth =
            if self.doc.has_shadow_trees() { self.doc.containing_shadow_root(node).map_or(0, |r| crate::shadow::tree_depth(self.doc, r)) } else { 0 };
        let author = move |block: Rc<DeclarationBlock>, attached: bool, order: u32| {
            let has = |i: bool| block.declarations().iter().any(|d| d.important == i);
            let present = [(false, has(false)), (true, has(true))];
            present.into_iter().filter(|p| p.1).map(move |(important, _)| Applied {
                block: block.clone(),
                important,
                origin: Origin::Author,
                // Los atributos de presentacion van por debajo de cualquier capa.
                layer: if attached { UNLAYERED } else { 0 },
                specificity: 0,
                proximity: 0,
                order,
                attached,
                depth: own_depth,
            })
        };
        let names = self.names;
        // La mayoria de elementos solo lleva atributos que nunca son de presentacion. Las
        // celdas van aparte: dependen de los de su tabla.
        let plain = |a: &Attribute| [names.class, names.id, names.style, names.href].contains(&a.name);
        let cell = e.name == names.td || e.name == names.th;
        // Un `<img>` de un `<picture>` puede tomar sus medidas de un `<source>`.
        let bare = !cell && e.attributes.iter().all(plain) && !(e.is_html("img") && picture_of(self.doc, node).is_some());
        let mut hints = if bare { String::new() } else { presentational_hints(self.doc, node, e, self.env.device, self.urls) };
        for (prop, value) in self.extra_hints.get(&node).into_iter().flatten() {
            let _ = write!(hints, "{prop}:{value};");
        }
        if !hints.is_empty() {
            own.extend(author(self.inline.get(&hints, self.quirks), false, 0));
        }
        let admitted = |t: &str| self.style_gate.as_ref().is_none_or(|g| g.admits(node, t));
        if let Some(text) = Names::attr(e, names.style).filter(|t| !t.trim().is_empty() && admitted(t)) {
            own.extend(author(self.inline.get(text, self.quirks), true, 0));
        }
        if let Some(b) = extra_block {
            own.extend(author(b.clone(), true, 1));
        }
        let container = if self.containers.is_empty() { (None, None) } else { self.container(data, node, None).map_or((None, None), |c| (c.1, c.2)) };
        // Lo mismo sobre uno de sus pseudoelementos.
        let pseudo_extra: Option<(PseudoElement, Vec<Applied>)> = self.pseudo_extra.as_ref().map(|(p, b)| (*p, author(b.clone(), true, 1).collect()));
        // Con una declaracion de mas (un fotograma clave que se resuelve), sin sus valores animados.
        let plain = extra_block.is_some() || pseudo_extra.is_some();
        let animated = if plain { None } else { self.animated.get(&node).cloned() };
        let animated_custom = if plain { None } else { self.animated_custom.get(&node).cloned() };
        let moving = animated.is_some() || animated_custom.is_some();
        let root_font = self.root_font.clone();
        let is_root = parents.style.is_none();

        self.match_rules(data, node, e, false);
        self.stats.rules_matched += self.matched.len();
        let applied = self.applied(None, &own);
        let mut input = ElementInput {
            parent: parents.style.as_ref(),
            root_font: root_font.as_ref().filter(|_| !is_root),
            container,
            animated: animated.as_deref(),
            animated_custom: animated_custom.as_deref(),
            pseudo: false,
            no_contents: no_contents(e),
        };
        // Capa superior: su posicion pasa a absoluta si no es absoluta o fija.
        let flags = self.state.state(node);
        let popover = flags.contains(StateFlags::POPOVER_OPEN) && e.attr("popover").is_some();
        let in_layer = flags.contains(StateFlags::MODAL) || flags.contains(StateFlags::FULLSCREEN) || popover;
        // La raiz a pantalla completa ya es el lienzo: no cambia de sitio.
        let order = if in_layer && !is_root { self.state.top_layer_order(node).saturating_add(1) } else { 0 };
        let lift = |style: &mut Rc<ComputedStyle>| {
            if order > 0 && style.layout.display != Display::None {
                let s = Rc::make_mut(style);
                s.top_layer = order;
                // En la capa superior no hay `contents`: hace falta una caja.
                if s.layout.display == Display::Contents {
                    Rc::make_mut(&mut s.layout).display = Display::Block;
                }
                if !matches!(s.layout.position, Position::Absolute | Position::Fixed) {
                    Rc::make_mut(&mut s.layout).position = Position::Absolute;
                }
            }
        };
        let mut style = self.style_from(&applied, &input, false);
        lift(&mut style);
        let parent_dep = self.scratch.parent_dep;
        let mut var_refs = self.scratch.var_refs.clone();
        let own_vars = self.scratch.own_vars.clone();
        let mut declared_indep = self.scratch.declared_indep;
        // Con animaciones, propias o de un antepasado que le llegan por herencia, tambien el
        // estilo sin ellas, en la misma pasada.
        let skewed = parents.base.as_ref().filter(|b| parents.style.as_ref().is_some_and(|s| parent_dep || !same_heritable(b, s)));
        // Con la fuente de la raiz animada, los `rem` de cualquiera cambian sin las animaciones.
        let root_base = self.root_base_font.clone().filter(|_| !is_root);
        let base = if moving || skewed.is_some() || root_base.is_some() {
            input.parent = skewed.or(parents.style.as_ref());
            input.animated = None;
            input.animated_custom = None;
            input.root_font = root_base.as_ref().or(input.root_font);
            let mut base = self.style_from(&applied, &input, false);
            lift(&mut base);
            Some(base).filter(|b| moving || **b != *style)
        } else {
            None
        };
        if is_root {
            self.root_font = Some(style.font.clone());
            self.root_base_font = base.as_ref().filter(|b| b.font != style.font).map(|b| b.font.clone());
        }

        let mut pseudos = Vec::new();
        let mut pseudo_base = Vec::new();
        if self.matched.iter().any(|m| m.0.is_some()) {
            for pseudo in PseudoElement::ALL {
                // Solo se calculan los pseudoelementos que el elemento puede tener.
                let applies = match pseudo {
                    PseudoElement::Marker => style.layout.display == Display::ListItem,
                    PseudoElement::Placeholder => e.is_html("input") || e.is_html("textarea"),
                    PseudoElement::FileSelectorButton => e.is_html("input"),
                    PseudoElement::Cue => e.is_html("video"),
                    PseudoElement::Backdrop => e.is_html("dialog") || e.attr("popover").is_some() || self.state.state(node).contains(StateFlags::FULLSCREEN),
                    _ => true,
                };
                if !applies || !self.matched.iter().any(|m| m.0 == Some(pseudo)) {
                    continue;
                }
                let extra = pseudo_extra.as_ref().filter(|x| x.0 == pseudo);
                let applied = self.applied(Some(pseudo), extra.map_or(&[], |x| &x.1));
                let running = if plain || self.animated_pseudo.is_empty() { None } else { self.animated_pseudo.get(&(node, pseudo)).cloned() };
                let root_font = self.root_font.clone();
                let mut input = ElementInput {
                    parent: Some(&style),
                    root_font: root_font.as_ref(),
                    container,
                    animated: running.as_ref().and_then(|a| a.values.as_deref()),
                    animated_custom: running.as_ref().and_then(|a| a.custom.as_deref()),
                    pseudo: true,
                    no_contents: false,
                };
                let mut ps = self.style_from(&applied, &input, false);
                // El telon se pinta justo debajo de su elemento, en la capa superior.
                if pseudo == PseudoElement::Backdrop {
                    lift(&mut ps);
                }
                var_refs = var_refs.union(&self.scratch.var_refs);
                if self.scratch.own_vars.is_some() {
                    var_refs = crate::custom::VarRefs::All;
                }
                declared_indep |= self.scratch.declared_indep;
                // Sin contenido, `::before` y `::after` no generan caja.
                let generated = matches!(pseudo, PseudoElement::Before | PseudoElement::After);
                if !generated || extra.is_some() || matches!(ps.misc.content, Content::Items(_)) {
                    // Como el del elemento: el estilo sin animaciones, propias o heredadas.
                    if running.is_some() || base.is_some() {
                        input.parent = base.as_ref().or(Some(&style));
                        input.animated = None;
                        input.animated_custom = None;
                        input.root_font = root_base.as_ref().or(input.root_font);
                        let mut b = self.style_from(&applied, &input, false);
                        if pseudo == PseudoElement::Backdrop {
                            lift(&mut b);
                        }
                        if running.is_some() || *b != *ps {
                            pseudo_base.push((pseudo, b));
                        }
                    }
                    pseudos.push((pseudo, ps));
                }
            }
        }

        // Segundo calculo, solo para pintar, dentro de enlaces visitados.
        let is_visited_link = self.state.state(node).contains(StateFlags::VISITED) && names.is_link(e);
        let visited = if is_visited_link || parents.visited.is_some() {
            self.match_rules(data, node, e, true);
            let applied = self.applied(None, &own);
            let input = ElementInput {
                parent: parents.visited.as_ref().or(parents.style.as_ref()),
                root_font: root_font.as_ref().filter(|_| !is_root),
                container,
                animated: animated.as_deref(),
                animated_custom: animated_custom.as_deref(),
                pseudo: false,
                no_contents: no_contents(e),
            };
            let v = self.style_from(&applied, &input, true);
            var_refs = var_refs.union(&self.scratch.var_refs);
            if self.scratch.own_vars.is_some() {
                var_refs = crate::custom::VarRefs::All;
            }
            declared_indep |= self.scratch.declared_indep;
            Some(v)
        } else {
            None
        };
        ElementData { style, base, visited, pseudos, pseudo_base: pseudo_base.into(), stamp: 0, forced: false, parent_dep, var_refs, own_vars, declared_indep }
    }
}

/// Lo que un hijo puede tomar de su padre sin pedirlo con `inherit`: las propiedades que se
/// heredan y si el padre es flex o grid (sus hijos se convierten en bloques).
fn same_heritable(a: &ComputedStyle, b: &ComputedStyle) -> bool {
    fn eq<T: PartialEq>(x: &Rc<T>, y: &Rc<T>) -> bool {
        Rc::ptr_eq(x, y) || x == y
    }
    let custom = |s: &ComputedStyle| CustomMap::heritable(&s.custom);
    eq(&a.font, &b.font)
        && eq(&a.text, &b.text)
        && eq(&a.inherited, &b.inherited)
        && eq(&a.rare, &b.rare)
        && eq(&custom(a), &custom(b))
        && a.explicit_font_size == b.explicit_font_size
        && a.layout.display.is_flex_or_grid() == b.layout.display.is_flex_or_grid()
}

/// Lo que cambio de lo heredable cuando solo son variables ([`crate::custom::var_hash`],
/// ordenadas) o propiedades independientes ([`crate::cascade::INDEPENDENT`]); `None` si cambio
/// algo mas.
/// El tercer campo dice si no cambio nada mas (ni lo que no se hereda): entonces tambien pueden
/// tomarlo los hijos que piden con `inherit` algo que no se hereda.
type InheritChange = (Rc<[u32]>, u8, bool);
fn inherit_change(a: &ComputedStyle, b: &ComputedStyle, seen: &mut crate::custom::VarDiffs) -> Option<InheritChange> {
    fn eq<T: PartialEq>(x: &Rc<T>, y: &Rc<T>) -> bool {
        Rc::ptr_eq(x, y) || x == y
    }
    let rest = eq(&a.font, &b.font)
        && eq(&a.text, &b.text)
        && eq(&a.rare, &b.rare)
        && a.explicit_font_size == b.explicit_font_size
        && a.layout.display.is_flex_or_grid() == b.layout.display.is_flex_or_grid();
    if !rest {
        return None;
    }
    let mut indep = 0;
    if !eq(&a.inherited, &b.inherited) {
        let mut c = b.clone();
        for (i, id) in crate::cascade::INDEPENDENT.iter().enumerate() {
            if a.get(*id) != b.get(*id) {
                indep |= 1 << i;
                c.copy_from(*id, a);
            }
        }
        if !eq(&a.inherited, &c.inherited) {
            return None;
        }
    }
    let (from, to) = (CustomMap::heritable(&a.custom), CustomMap::heritable(&b.custom));
    let vars: Rc<[u32]> = if eq(&from, &to) { Rc::from([]) } else { to.changed_vars(&from, seen).into() };
    // Mismos valores con otra forma: los hijos que heredan el mapa tienen que tomar el nuevo, y
    // los que declaran variables propias, rehacer el suyo.
    if vars.is_empty() && !eq(&from, &to) {
        return None;
    }
    let mut c = b.clone();
    c.custom = a.custom.clone();
    for id in crate::cascade::INDEPENDENT {
        c.copy_from(id, a);
    }
    // Las registradas que no se heredan solo las toma quien las pide con `inherit`.
    let pure = c == *a && a.custom.locals() == b.custom.locals();
    Some((vars, indep, pure))
}

/// Fuente de la raiz `d` sin sus animaciones, si es otra.
fn root_base_font(d: &ElementData) -> Option<Rc<Font>> {
    d.base.as_ref().filter(|b| b.font != d.style.font).map(|b| b.font.clone())
}

/// Lo que sus hijos heredan sin las animaciones no es lo que heredan con ellas.
fn skewed_base(d: &ElementData) -> bool {
    d.base.as_ref().is_some_and(|b| !same_heritable(b, &d.style))
}

/// El hijo puede tomar del padre lo que cambio sin recalcularse: no usa esas variables, no
/// declara esas propiedades, no tiene cambios propios pendientes ni toma nada mas del padre.
fn takes_inherited(d: &ElementData, (vars, indep, pure): &InheritChange, stamp: u32, dirty: bool) -> bool {
    let indep = *indep;
    let parent_dep = d.parent_dep && !*pure;
    // Con animaciones hay que rehacer tambien el estilo base.
    d.base.is_none()
        && d.pseudo_base.is_empty()
        && !d.var_refs.intersects(vars)
        && d.declared_indep & indep == 0
        && (indep == 0 || d.visited.is_none())
        && !parent_dep
        && d.stamp != stamp
        && !dirty
}

impl StyleEngine {
    /// Motor con la hoja del agente de usuario ya incluida.
    pub fn new(device: Device) -> Self {
        Self {
            base: base_style(&device, &Registry::default()),
            registry: Rc::default(),
            registered: Vec::new(),
            url_resolver: None,
            sources_stale: false,
            device,
            sheets: Vec::new(),
            owners: FastMap::default(),
            implicit: ImplicitRoots::default(),
            next_sheet: 0,
            stylist: None,
            stale: None,
            appended: None,
            grown: 0,
            stylist_quirks: false,
            data: FastMap::default(),
            sibling_parents: FastMap::default(),
            dirty: Dirty { all: true, ..Dirty::default() },
            cache: StyleCache::default(),
            inline: InlineCache::default(),
            containers: FastMap::default(),
            animated: FastMap::default(),
            animated_custom: FastMap::default(),
            animated_pseudo: FastMap::default(),
            moved_pseudos: false,
            prior_pseudos: None,
            extra_hints: FastMap::default(),
            style_gate: None,
            gate_sweep: false,
            stamp: 0,
            viewport_used: false,
            loose: Loose::default(),
            unit_inset: (0.0, 0.0),
            needs_sweep: false,
            generation: 0,
            prev_generation: 0,
            restyled: None,
            history: Default::default(),
            removed: Some(Vec::new()),
            scoped: Default::default(),
            sheet_keys: None,
        }
    }

    /// Hojas de un arbol de sombra (`<style>` de dentro y `adoptedStyleSheets`), en orden.
    pub fn set_shadow_sheets(&mut self, root: NodeId, sheets: Vec<Rc<StyleSheet>>) {
        if self.scoped.set(root, sheets) {
            self.invalidate_all();
        }
    }

    /// Las raices implicitas de las hojas de un arbol de sombra, en el orden de sus hojas.
    pub fn set_shadow_implicit_roots(&mut self, root: NodeId, roots: Vec<Option<NodeId>>) {
        let old = self.implicit.shadow.get(&root);
        if old == Some(&roots) {
            return;
        }
        // Solo importa si alguna hoja tiene un `@scope` sin inicio.
        let used = old.is_some() && self.scoped.built.get(&root).is_some_and(|s| s.implicit_scopes);
        self.implicit.shadow.insert(root, roots);
        if used {
            self.invalidate_all();
        }
    }

    /// El `<style>` o `<link>` del que sale una hoja del documento.
    pub fn set_sheet_owner(&mut self, sheet: SheetId, owner: NodeId) {
        self.owners.insert(sheet, owner);
    }

    /// Las raices implicitas de las hojas del documento, en el orden en que forman la tabla. Si
    /// cambian (un `<style>` cambio de sitio) se recalcula todo.
    fn resolve_implicit_roots(&mut self, doc: &Document, stylist: &Stylist) {
        if !stylist.implicit_scopes {
            return;
        }
        let user_agent = if self.stylist_quirks { 2 } else { 1 };
        // Las adoptadas no tienen duenio: su raiz es la del documento.
        let roots = std::iter::repeat_n(None, user_agent)
            .chain(self.sheets.iter().map(|s| self.owners.get(&s.0).and_then(|o| implicit_scope_root(doc, *o))))
            .chain(self.scoped.document.iter().map(|_| doc.document_element()))
            .collect::<Vec<_>>();
        if roots != self.implicit.document {
            self.implicit.document = roots;
            self.invalidate_all();
        }
    }

    /// Hojas de `document.adoptedStyleSheets`, que van detras de las del documento.
    pub fn set_adopted_sheets(&mut self, sheets: Vec<Rc<StyleSheet>>) {
        let same = sheets.len() == self.scoped.document.len() && sheets.iter().zip(&self.scoped.document).all(|(a, b)| Rc::ptr_eq(a, b));
        if !same {
            self.scoped.document = sheets;
            self.sheets_changed();
        }
    }

    pub fn device(&self) -> &Device {
        &self.device
    }

    /// Cambia viewport o preferencias. Solo fuerza a recalcular si alguna consulta de medios
    /// cambia de resultado o hay valores que dependen de lo que cambio.
    pub fn set_device(&mut self, device: Device) {
        let old = std::mem::replace(&mut self.device, device);
        self.loose.styles.clear();
        self.sources_stale = true;
        let d = &self.device;
        let only_size = old.media == d.media
            && old.dppx == d.dppx
            && old.prefers_dark == d.prefers_dark
            && old.forced_colors == d.forced_colors
            && old.default_font_size == d.default_font_size
            && old.default_monospace_size == d.default_monospace_size
            && match (&old.font_metrics, &d.font_metrics) {
                (None, None) => true,
                (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                _ => false,
            };
        self.appended = None;
        let old_media = self.stylist.take().map(|s| s.media_results.clone());
        self.scoped.clear_built();
        self.base = base_style(&self.device, &self.registry);
        if only_size && !self.viewport_used && old_media.is_some() {
            let quirks = self.stylist_quirks;
            let new = self.build_stylist(quirks);
            let same = old_media.as_ref() == Some(&new.media_results);
            self.update_registry(&new);
            self.stylist = Some(Rc::new(new));
            if same && !self.dirty.all {
                return;
            }
        }
        self.invalidate_all();
    }

    /// Anade una hoja al final de las de su origen (el orden de insercion es el del documento).
    pub fn add_sheet(&mut self, sheet: Rc<StyleSheet>, origin: Origin) -> SheetId {
        let id = SheetId(self.next_sheet);
        self.next_sheet += 1;
        // Al final de todas las hojas (no hay `adoptedStyleSheets` detras): se puede anadir a la
        // tabla que ya hay.
        let tail = origin == Origin::Author && self.scoped.document.is_empty();
        let prev = match self.appended.take() {
            Some(p) => Some(p),
            None => self.stylist.clone().map(|s| (s, Vec::new())),
        };
        self.sheet_changed(&sheet);
        if tail && let Some((base, mut list)) = prev {
            list.push(sheet.clone());
            self.appended = Some((base, list));
        }
        self.sheets.push((id, sheet, origin));
        id
    }

    /// Inserta una hoja antes de otra ya registrada.
    pub fn insert_sheet_before(&mut self, sheet: Rc<StyleSheet>, origin: Origin, before: SheetId) -> SheetId {
        let id = SheetId(self.next_sheet);
        self.next_sheet += 1;
        let at = self.sheets.iter().position(|s| s.0 == before).unwrap_or(self.sheets.len());
        self.appended = None;
        self.sheet_changed(&sheet);
        self.sheets.insert(at, (id, sheet, origin));
        id
    }

    pub fn remove_sheet(&mut self, id: SheetId) -> Option<Rc<StyleSheet>> {
        let at = self.sheets.iter().position(|s| s.0 == id)?;
        let sheet = self.sheets.remove(at).1;
        self.owners.remove(&id);
        self.appended = None;
        self.sheet_changed(&sheet);
        Some(sheet)
    }

    /// Se anadio o retiro `sheet`. Si todas sus reglas exigen al sujeto algun nombre, solo hay
    /// que recalcular los elementos que lo tienen (y lo que hereden de ellos), no el documento
    /// entero: en una pagina que va anadiendo `<style>` con sus scripts, cada hoja costaba un
    /// recalculo completo.
    fn sheet_changed(&mut self, sheet: &StyleSheet) {
        let targeted = !self.dirty.all && (self.stylist.is_some() || self.sheet_keys.is_some());
        match sheet_subject_keys(sheet).filter(|_| targeted) {
            Some(keys) => {
                if let Some(s) = self.stylist.take() {
                    self.stale = Some(s);
                }
                self.sheet_keys.get_or_insert_with(Default::default).extend(keys);
            }
            None => self.sheets_changed(),
        }
    }

    /// Veces que la tabla de reglas se amplio con hojas nuevas en vez de rehacerse.
    pub fn stylist_appends(&self) -> u32 {
        self.grown
    }

    pub fn sheet(&self, id: SheetId) -> Option<&Rc<StyleSheet>> {
        self.sheets.iter().find(|s| s.0 == id).map(|s| &s.1)
    }

    /// Acceso para modificar una hoja (CSSOM). Invalida todos los estilos.
    pub fn sheet_mut(&mut self, id: SheetId) -> Option<&mut StyleSheet> {
        self.sheets_changed();
        self.sheets.iter_mut().find(|s| s.0 == id).map(|s| Rc::make_mut(&mut s.1))
    }

    fn sheets_changed(&mut self) {
        self.appended = None;
        self.stylist = None;
        self.stale = None;
        self.sheet_keys = None;
        self.invalidate_all();
    }

    fn build_stylist(&self, quirks: bool) -> Stylist {
        let (ua, ua_quirks) = ua_stylesheets();
        let mut all = vec![(ua, Origin::UserAgent)];
        if quirks {
            all.push((ua_quirks, Origin::UserAgent));
        }
        all.extend(self.sheets.iter().map(|s| (s.1.clone(), s.2)));
        all.extend(self.scoped.document.iter().map(|s| (s.clone(), Origin::Author)));
        Stylist::build(&all, &self.device)
    }

    fn ensure_stylist(&mut self, doc: &Document) -> Rc<Stylist> {
        let quirks = doc.quirks_mode == QuirksMode::Quirks;
        if self.stylist.is_none() || self.stylist_quirks != quirks {
            let same_quirks = self.stylist_quirks == quirks;
            let appended = self.appended.take().filter(|_| same_quirks && self.stylist.is_none());
            // La tabla de antes solo la tienen `stale` y `appended`: sin mas copias se amplia sin
            // copiarla.
            self.stale = None;
            let grown = appended.and_then(|(base, sheets)| {
                let mut st = Rc::try_unwrap(base).ok()?;
                sheets.iter().all(|s| st.append(s, &self.device)).then_some(st)
            });
            self.stylist = Some(Rc::new(match grown {
                Some(st) => {
                    self.grown += 1;
                    st
                }
                None => self.build_stylist(quirks),
            }));
            self.stale = None;
            self.stylist_quirks = quirks;
            self.loose.styles.clear();
            if let Some(built) = self.stylist.clone() {
                self.update_registry(&built);
            }
            match self.sheet_keys.take() {
                // Solo cambiaron hojas cuyas reglas exigen nombres: se recalculan esos.
                Some(keys) if same_quirks && !self.dirty.all && !doc.has_shadow_trees() => {
                    let root = doc.document_element();
                    for n in doc.descendants(doc.root()) {
                        if let Some(subtree) = doc.element(n).and_then(|e| keys.affects(e, Some(n) == root)) {
                            self.mark(n, subtree);
                        }
                    }
                }
                _ => self.dirty.all = true,
            }
        }
        self.stylist.clone().unwrap_or_default()
    }

    /// Registra una propiedad (`CSS.registerProperty`); manda sobre cualquier `@property`.
    /// `false` si ya estaba registrada asi.
    pub fn register_property(&mut self, registration: Registration) -> bool {
        if self.registered.iter().any(|r| r.name == registration.name) {
            return false;
        }
        self.registered.push(Rc::new(registration));
        self.sheets_changed();
        true
    }

    /// Las propiedades registradas salen de las reglas y de `CSS.registerProperty`. Si cambian,
    /// cambian los valores iniciales y la herencia en todo el documento.
    fn update_registry(&mut self, stylist: &Stylist) {
        if stylist.properties.is_empty() && self.registered.is_empty() && self.registry.is_empty() {
            return;
        }
        let registry = Registry::new(stylist.properties.iter().chain(&self.registered).cloned(), self.url_resolver.clone());
        if registry != *self.registry {
            self.registry = Rc::new(registry);
            self.base = base_style(&self.device, &self.registry);
            self.invalidate_all();
        }
    }

    // --- Invalidacion ---

    /// Indice con las dependencias de las reglas: el actual o, si falta rehacerlo, el anterior.
    fn deps_stylist(&self) -> Option<Rc<Stylist>> {
        self.stylist.clone().or_else(|| self.stale.clone())
    }

    pub fn invalidate_all(&mut self) {
        self.loose.styles.clear();
        self.dirty.all = true;
        self.dirty.nodes.clear();
        self.dirty.parents.clear();
        self.dirty.has_anchors.clear();
        self.dirty.sibling_scans.clear();
    }

    /// Con `on`, los atributos `style` solo se aplican si se admitieron con
    /// [`StyleEngine::admit_style_attr`] (y con el mismo texto): lo no juzgado no se aplica.
    /// `admitted`: los que se admiten al activarlo (los que ya habia).
    pub fn set_style_gate<'t>(&mut self, on: bool, admitted: impl IntoIterator<Item = (NodeId, &'t str)>) {
        if on != self.style_gate.is_some() {
            self.style_gate = on.then(|| {
                let mut g = StyleGate { admitted: FastMap::default(), keys: std::hash::RandomState::new() };
                g.admitted = admitted.into_iter().map(|(n, t)| (n, g.keys.hash_one(t))).collect();
                g
            });
            self.invalidate_all();
        }
    }

    /// Admite (`Some`) o no el atributo `style` de `node` con ese texto.
    pub fn admit_style_attr(&mut self, node: NodeId, text: Option<&str>) {
        let Some(g) = &mut self.style_gate else { return };
        let changed = match text {
            Some(t) => g.admitted.insert(node, g.keys.hash_one(t)).is_none_or(|old| old != g.keys.hash_one(t)),
            None => g.admitted.remove(&node).is_some(),
        };
        if changed {
            self.mark(node, false);
        }
    }

    /// Atributos `style` admitidos que se recuerdan (`None` sin filtro, ver
    /// [`StyleEngine::set_style_gate`]): los de nodos liberados se olvidan al recalcular.
    pub fn style_gate_len(&self) -> Option<usize> {
        self.style_gate.as_ref().map(|g| g.admitted.len())
    }

    /// El atributo `style` de `node` con `text` se aplica.
    pub fn style_attr_admitted(&self, node: NodeId, text: &str) -> bool {
        self.style_gate.as_ref().is_none_or(|g| g.admits(node, text))
    }

    pub fn invalidate_subtree(&mut self, node: NodeId) {
        self.mark(node, true);
    }

    fn mark(&mut self, node: NodeId, subtree: bool) {
        if !self.dirty.all {
            *self.dirty.nodes.entry(node).or_insert(false) |= subtree;
        }
    }

    /// `true` si toca recorrer ahora los hermanos bajo `parent`; si no, queda apuntado. Con muchos
    /// cambios bajo un mismo padre, recorrer sus hijos en cada uno saldria cuadratico.
    fn should_walk_siblings(&mut self, parent: NodeId) -> bool {
        if self.dirty.all {
            return false;
        }
        match self.dirty.parents.entry(parent) {
            Entry::Vacant(e) => {
                e.insert(false);
                true
            }
            Entry::Occupied(mut e) => {
                e.insert(true);
                false
            }
        }
    }

    fn apply_flags(&mut self, doc: &Document, node: NodeId, flags: u8) {
        if flags & DEP_HAS != 0 {
            let n = doc.get(node);
            self.invalidate_has(doc, n.and_then(|n| n.parent()), n.and_then(|n| n.prev_sibling()));
        }
        if flags & DEP_ALL_SIBLINGS != 0
            && !self.dirty.all
            && let Some(parent) = doc.get(node).and_then(|n| n.parent())
        {
            self.dirty.parents.insert(parent, true);
        }
        // Con solo `+` (y similares de un paso) basta con el elemento siguiente.
        let far = self.deps_stylist().is_none_or(|s| s.deps.forward_far);
        if flags & DEP_SIBLINGS != 0
            && let Some(parent) = doc.get(node).and_then(|n| n.parent())
            && (!far || doc.children(parent).nth(FEW_CHILDREN).is_none() || self.should_walk_siblings(parent))
        {
            let mut next = doc.get(node).and_then(|n| n.next_sibling());
            while let Some(s) = next {
                if doc.element(s).is_some() {
                    self.mark_sibling(doc, s);
                    if !far {
                        break;
                    }
                }
                next = doc.get(s).and_then(|n| n.next_sibling());
            }
        }
        if flags & (DEP_SELF | DEP_SUBTREE) != 0 {
            self.mark(node, flags & DEP_SUBTREE != 0);
        }
    }

    /// Marca un hermano afectado por un cambio entre hermanos y, de su subarbol, a quien puede
    /// alcanzar ese cambio (`.a ~ .b .c`: los `.c`).
    fn mark_sibling(&mut self, doc: &Document, s: NodeId) {
        if doc.element(s).is_none() {
            return;
        }
        let Some(stylist) = self.deps_stylist() else { return self.mark(s, true) };
        let deps = &stylist.deps;
        if !deps.sibling_subtree {
            self.mark(s, false);
        } else if deps.sibling_any || doc.has_shadow_trees() {
            self.mark(s, true);
        } else {
            // Del subarbol del hermano, solo los que pueden ser sujeto de esas reglas: se buscan
            // una vez al calcular, aunque cambien muchos hermanos.
            self.mark(s, false);
            if !self.dirty.all {
                self.dirty.sibling_scans.insert(s, ());
            }
        }
    }

    /// Marca, del subarbol de los hermanos pendientes (sin repetir los que estan dentro de otro),
    /// a los posibles sujetos de las dependencias de hermanos que bajan.
    fn mark_sibling_subjects(&mut self, doc: &Document, stylist: &Stylist) {
        let set = std::mem::take(&mut self.dirty.sibling_scans);
        let deps = &stylist.deps;
        for s in set.keys() {
            if !doc.is_connected(*s) || doc.ancestors(*s).any(|x| set.contains_key(&x)) {
                continue;
            }
            // El propio hermano tambien puede ser `.t` en `.t > *`.
            for d in std::iter::once(*s).chain(doc.descendants(*s)) {
                let Some(e) = doc.element(d) else { continue };
                if !deps.sibling_deep.is_empty() && has_name(&deps.sibling_deep, e) {
                    self.mark(d, true);
                } else if has_name(&deps.sibling_targets, e) {
                    self.mark(d, false);
                } else if !deps.sibling_next.is_empty() || !deps.sibling_after.is_empty() {
                    // `.t + *`: el que sigue a un `.t`; `.t ~ *`: los que lo siguen.
                    let mut prev = doc.get(d).and_then(|n| n.prev_sibling());
                    let mut adjacent = true;
                    while let Some(p) = prev {
                        if let Some(x) = doc.element(p) {
                            if adjacent && has_name(&deps.sibling_next, x) || has_name(&deps.sibling_after, x) {
                                self.mark(d, false);
                                break;
                            }
                            adjacent = false;
                            if deps.sibling_after.is_empty() {
                                break;
                            }
                        }
                        prev = doc.get(p).and_then(|n| n.prev_sibling());
                    }
                }
            }
        }
    }

    /// Avisa de que cambio un atributo (ya aplicado en el DOM). `old` es su valor anterior.
    pub fn attribute_changed(&mut self, doc: &Document, node: NodeId, name: &str, old: Option<&str>) {
        let Some(stylist) = self.deps_stylist() else { return self.invalidate_all() };
        let deps = &stylist.deps;
        let new = doc.attr(node, name);
        self.sources_changed(doc, node, doc.get(node).and_then(|n| n.parent()));
        // El propio elemento siempre: el atributo puede ser de presentacion o `style`.
        let lower = name.to_ascii_lowercase();
        let mut flags = DEP_SELF | deps.attr(&lower);
        // Nombres que cambiaron, para acotar a quien afecta en el subarbol.
        let mut keys = vec![crate::stylist::attr_key(&lower)];
        let mut whole = false;
        match name {
            "class" => {
                let (old, new) = (old.unwrap_or(""), new.unwrap_or(""));
                let has = |set: &str, c: &str| set.split_ascii_whitespace().any(|x| x == c);
                let changed = old.split_ascii_whitespace().filter(|c| !has(new, c)).chain(new.split_ascii_whitespace().filter(|c| !has(old, c)));
                for c in changed.take(MAX_SELECTOR_PARTS) {
                    flags |= deps.class(c);
                    keys.push(crate::stylist::class_key(c));
                }
            }
            "id" => {
                flags |= deps.id(old.unwrap_or("")) | deps.id(new.unwrap_or(""));
                keys.extend([crate::stylist::id_key(old.unwrap_or("")), crate::stylist::id_key(new.unwrap_or(""))]);
            }
            // Atributos que heredan los descendientes o que estos consultan.
            "cellpadding" | "dir" | "lang" => {
                flags |= DEP_SUBTREE;
                whole = true;
            }
            _ => {}
        }
        // Si el elemento no puede cumplir ningun compuesto de un argumento de `:has()`, su
        // cambio no mueve ningun `:has()` (`:has(.precio[style=...])` y un `style` cualquiera).
        if flags & DEP_HAS != 0 && doc.element(node).is_some_and(|e| !deps.attr_may_affect_has(e, &keys)) {
            flags &= !DEP_HAS;
        }
        let shadow = self.shadow_flags(doc, node);
        whole |= shadow != 0 || doc.has_shadow_trees();
        let mut flags = flags | shadow;
        // Del subarbol, solo los que pueden ser sujeto de los selectores afectados.
        if flags & DEP_SUBTREE != 0
            && !whole
            && !self.dirty.all
            && let Some(targets) = deps.subtree_targets(&keys)
        {
            flags &= !DEP_SUBTREE;
            if !targets.is_empty() {
                for d in doc.descendants(node) {
                    if doc.element(d).is_some_and(|e| crate::stylist::has_name(&targets, e)) {
                        self.mark(d, false);
                    }
                }
            }
        }
        self.apply_flags(doc, node, flags);
    }

    /// Avisa de que cambiaron los indicadores de estado de un elemento.
    pub fn state_changed(&mut self, doc: &Document, node: NodeId, changed: StateFlags) {
        let Some(stylist) = self.deps_stylist() else { return self.invalidate_all() };
        let mut flags = doc.element(node).map_or_else(|| stylist.deps.state(changed), |e| stylist.deps.state_of(e, changed));
        // Entrar o salir de la capa superior cambia su estilo aunque ninguna regla lo mire.
        let top = StateFlags::MODAL.0 | StateFlags::FULLSCREEN.0 | StateFlags::POPOVER_OPEN.0;
        if changed.0 & top != 0 {
            flags |= DEP_SELF;
        }
        if flags != 0 || !self.scoped.sheets.is_empty() {
            flags |= self.shadow_flags(doc, node);
        }
        self.apply_flags(doc, node, flags);
    }

    /// Las dependencias de las hojas de sombra no se registran: un elemento que esta en un
    /// arbol de sombra, lo recibe un slot o es anfitrion se recalcula con su subarbol.
    fn shadow_flags(&self, doc: &Document, node: NodeId) -> u8 {
        if self.scoped.sheets.is_empty() || !doc.has_shadow_trees() {
            return 0;
        }
        let related = doc.shadow_root(node).is_some() || doc.assigned_slot(node).is_some() || doc.containing_shadow_root(node).is_some();
        if related { DEP_SELF | DEP_SUBTREE } else { 0 }
    }

    /// Algo cambio bajo `parent`, tras `prev`, que puede cambiar el resultado de algun `:has()`.
    /// Solo pueden cambiar los de sus ancestros y, si algun `:has()` mira a hermanos, los de los
    /// hermanos anteriores de cada uno: se marcan los que podrian ser el ancla, en vez de todo
    /// el documento.
    fn invalidate_has(&mut self, doc: &Document, parent: Option<NodeId>, prev: Option<NodeId>) {
        let Some(stylist) = self.deps_stylist() else { return self.invalidate_all() };
        let deps = &stylist.deps;
        let (siblings, subtree, later) = deps.has_reach();
        // Si los selectores afectados exigen nombres a su sujeto, del subarbol de las anclas
        // solo se recalculan los que los tienen, no el documento entero.
        let targets = deps.has_subtree_targets().filter(|_| subtree && !doc.has_shadow_trees());
        let anchor_subtree = subtree && targets.is_none();
        let mut anchors: Vec<NodeId> = Vec::new();
        let (mut cur, mut before, mut seen) = (parent, prev, 0usize);
        loop {
            if siblings {
                while let Some(s) = before {
                    seen += 1;
                    if doc.element(s).is_some_and(|e| deps.may_anchor(e)) {
                        self.mark(s, anchor_subtree);
                        anchors.push(s);
                        if later {
                            seen += self.mark_later_siblings(doc, s, targets.is_some());
                        }
                    }
                    before = doc.get(s).and_then(|n| n.prev_sibling());
                    if seen > MAX_HAS_INVALIDATION {
                        return self.invalidate_all();
                    }
                }
            }
            let Some(a) = cur else { break };
            seen += 1;
            if doc.element(a).is_some_and(|e| deps.may_anchor(e)) {
                self.mark(a, anchor_subtree);
                anchors.push(a);
                if later {
                    seen += self.mark_later_siblings(doc, a, targets.is_some());
                }
            }
            if seen > MAX_HAS_INVALIDATION {
                return self.invalidate_all();
            }
            before = doc.get(a).and_then(|n| n.prev_sibling());
            cur = doc.get(a).and_then(|n| n.parent());
        }
        // Del subarbol de cada ancla (sin repetir los que estan dentro de otra), los que pueden
        // ser sujeto de esos selectores.
        if targets.is_some() && !self.dirty.all {
            self.dirty.has_anchors.extend(anchors.into_iter().map(|a| (a, ())));
        }
    }

    /// Marca, del subarbol de las anclas de `:has()` pendientes (sin repetir las que estan
    /// dentro de otra), a los que pueden ser sujeto de esos selectores.
    fn mark_has_subjects(&mut self, doc: &Document, stylist: &Stylist) {
        let set = std::mem::take(&mut self.dirty.has_anchors);
        let Some((targets, deep)) = stylist.deps.has_subtree_targets() else { return };
        for a in set.keys() {
            if !doc.is_connected(*a) || doc.ancestors(*a).any(|x| set.contains_key(&x)) {
                continue;
            }
            for d in doc.descendants(*a) {
                let Some(e) = doc.element(d) else { continue };
                if !deep.is_empty() && crate::stylist::has_name(deep, e) {
                    self.mark(d, true);
                } else if crate::stylist::has_name(targets, e) {
                    self.mark(d, false);
                }
            }
        }
    }

    /// Marca los elementos que siguen a `n` entre sus hermanos con su subarbol o, con `targeted`,
    /// con los posibles sujetos de su subarbol (en la siguiente pasada). Devuelve cuantos nodos miro.
    fn mark_later_siblings(&mut self, doc: &Document, n: NodeId, targeted: bool) -> usize {
        let (mut next, mut seen) = (doc.get(n).and_then(|x| x.next_sibling()), 0);
        while let Some(s) = next {
            seen += 1;
            if doc.element(s).is_some() {
                // Con sujetos con nombre, de su subarbol solo los que pueden serlo, al calcular.
                self.mark(s, !targeted);
                if targeted && !self.dirty.all {
                    self.dirty.has_anchors.insert(s, ());
                }
            }
            next = doc.get(s).and_then(|x| x.next_sibling());
        }
        seen
    }

    /// Marca los hermanos a los que puede afectar que cambie lo que hay entre `prev` y
    /// `next` (un nodo insertado o retirado), y al padre si depende de su contenido.
    fn structure_changed(&mut self, doc: &Document, node: NodeId, parent: Option<NodeId>, prev: Option<NodeId>, next: Option<NodeId>) {
        let Some(stylist) = self.deps_stylist() else { return self.invalidate_all() };
        let deps = &stylist.deps;
        if deps.has && deps.may_affect_has(doc, node, next) {
            self.invalidate_has(doc, parent, prev);
        }
        if deps.empty
            && let Some(p) = parent.filter(|p| doc.element(*p).is_some())
        {
            self.mark(p, false);
        }
        // Solo en el sentido en que los hijos de este padre se compararon con reglas de hermanos.
        // El alcance (contiguo o lejano) es el de la hoja: dos pasos contiguos encadenados
        // (`:first-child + .b`) llegan mas lejos que cada uno.
        let bits = parent.and_then(|p| self.sibling_parents.get(&p)).copied().unwrap_or(0);
        // Por `+` y `~` solo importa si el nodo, o el elemento que queda antes de su hueco (que
        // deja o pasa a tener otro hermano siguiente), puede cumplir el compuesto de la izquierda.
        let left = |n: Option<NodeId>| match n.and_then(|n| doc.get(n)) {
            None => n.is_some(),
            Some(_) => doc.element(n.unwrap()).is_some_and(|e| has_name(&deps.sibling_left, e)),
        };
        let before = std::iter::successors(prev, |p| doc.get(*p).and_then(|x| x.prev_sibling())).find(|p| doc.element(*p).is_some());
        let adjacent = bits & SIB_ADJACENT != 0 && (deps.sibling_left_any || left(Some(node)) || left(before));
        let forward = deps.forward && (bits & SIB_FORWARD != 0 || adjacent);
        let backward = deps.backward && bits & SIB_BACKWARD != 0;
        let (forward_far, backward_far) = (deps.forward_far, deps.backward_far);
        if !(forward || backward) {
            return;
        }
        // Las dependencias lejanas se agrupan por padre; las del hermano contiguo no lo necesitan.
        // Bajo un padre con pocos hijos (como `<html>`) recorrerlos cada vez es barato, y agruparlos
        // recalcularia el subarbol de todos.
        let far = forward && forward_far || backward && backward_far;
        let few = parent.is_some_and(|p| doc.children(p).nth(FEW_CHILDREN).is_none());
        if far && !few && !parent.is_some_and(|p| self.should_walk_siblings(p)) {
            return;
        }
        let mut walk = |start: Option<NodeId>, forward: bool, far: bool| {
            let mut cur = start;
            while let Some(n) = cur {
                if doc.element(n).is_some() {
                    self.mark_sibling(doc, n);
                    if !far {
                        return;
                    }
                }
                cur = doc.get(n).and_then(|x| if forward { x.next_sibling() } else { x.prev_sibling() });
            }
        };
        if forward {
            walk(next, true, forward_far);
        }
        if backward {
            walk(prev, false, backward_far);
        }
    }

    /// Un `<source>` de un `<picture>` da medidas a sus `<img>`: si es eso lo que cambio (o algo
    /// que ya no existe), se recalculan.
    fn sources_changed(&mut self, doc: &Document, source: NodeId, parent: Option<NodeId>) {
        if doc.element(source).is_some_and(|e| !e.is_html("source")) {
            return;
        }
        let Some(p) = parent.filter(|p| doc.element(*p).is_some_and(|e| e.is_html("picture"))) else { return };
        for img in doc.children(p).filter(|c| doc.element(*c).is_some_and(|e| e.is_html("img"))) {
            self.mark(img, false);
        }
    }

    /// Avisa de que un nodo (con su subarbol) se inserto en el arbol.
    pub fn node_inserted(&mut self, doc: &Document, node: NodeId) {
        let Some(n) = doc.get(node) else { return };
        if n.as_element().is_some() {
            self.mark(node, true);
        }
        self.sources_changed(doc, node, n.parent());
        self.structure_changed(doc, node, n.parent(), n.prev_sibling(), n.next_sibling());
    }

    /// Avisa de que un nodo se separo de `parent`, donde estaba entre `prev` y `next` (sus
    /// antiguos hermanos, si los tenia). Puede llamarse antes o despues de liberarlo.
    pub fn node_removed(&mut self, doc: &Document, parent: NodeId, node: NodeId, prev: Option<NodeId>, next: Option<NodeId>) {
        self.gate_sweep |= self.style_gate.is_some();
        self.sources_changed(doc, node, Some(parent));
        if doc.get(node).is_some() {
            if self.data.remove(&node).is_some() {
                note(&mut self.removed, node);
            }
            if !self.extra_hints.is_empty() {
                self.extra_hints.retain(|n, _| *n != node && !doc.ancestors(*n).any(|a| a == node));
            }
            let shadow = doc.has_shadow_trees();
            self.sibling_parents.remove(&node);
            for d in doc.descendants(node) {
                if self.data.remove(&d).is_some() {
                    note(&mut self.removed, d);
                }
                self.sibling_parents.remove(&d);
            }
            if shadow {
                for d in doc.shadow_including_inclusive_descendants(node) {
                    if self.data.remove(&d).is_some() {
                        note(&mut self.removed, d);
                    }
                }
            }
        } else {
            self.needs_sweep = true;
        }
        self.structure_changed(doc, node, Some(parent), prev, next);
    }

    /// Avisa de que cambio el texto contenido directamente en `parent` (afecta a `:empty`).
    pub fn text_changed(&mut self, doc: &Document, parent: NodeId) {
        let Some(stylist) = self.deps_stylist() else { return self.invalidate_all() };
        if stylist.deps.has && stylist.deps.empty {
            let n = doc.get(parent);
            self.invalidate_has(doc, n.and_then(|n| n.parent()), n.and_then(|n| n.prev_sibling()));
        }
        if stylist.deps.empty && doc.element(parent).is_some() {
            self.mark(parent, false);
        }
    }

    /// Tamano de la caja de contenido de un contenedor de consultas, que conoce el layout.
    /// `None` cuando deja de conocerse.
    /// Alguna hoja tiene consultas de contenedor: los estilos dependen del layout.
    pub fn uses_container_queries(&self) -> bool {
        self.stylist.as_ref().is_some_and(|s| s.containers.len() > 1)
    }

    /// Si el estilo de `node` puede depender del layout: hay consultas de contenedor y un
    /// contenedor por encima.
    pub fn depends_on_layout(&self, doc: &Document, node: NodeId) -> bool {
        self.uses_container_queries() && doc.ancestors(node).any(|a| self.data.get(&a).is_some_and(|d| d.style.layout.container_type != ContainerType::Normal))
    }

    pub fn set_container_size(&mut self, node: NodeId, size: Option<(f32, f32)>) {
        let changed = match size {
            Some(s) => self.containers.insert(node, s) != Some(s),
            None => self.containers.remove(&node).is_some(),
        };
        if changed {
            self.mark(node, true);
        }
    }

    /// Un atributo de presentacion que no esta en el documento: lo pone el motor y va despues de
    /// los del elemento. `None` lo quita.
    pub fn set_extra_hint(&mut self, node: NodeId, prop: &'static str, value: Option<String>) {
        let list = self.extra_hints.entry(node).or_default();
        list.retain(|(p, _)| *p != prop);
        list.extend(value.map(|v| (prop, v)));
        if list.is_empty() {
            self.extra_hints.remove(&node);
        }
        self.mark(node, false);
    }

    /// Valores impuestos por animaciones o transiciones en curso sobre un elemento. Si son los
    /// que ya tenia no hay nada que recalcular: devuelve si cambiaron.
    pub fn set_animated(&mut self, node: NodeId, values: Option<Rc<[PropertyValue]>>) -> bool {
        let old = self.animated.get(&node);
        let same = match (&values, old) {
            (Some(a), Some(b)) => Rc::ptr_eq(a, b) || **a == **b,
            (None, None) => true,
            _ => false,
        };
        if same {
            return false;
        }
        match values {
            Some(v) => self.animated.insert(node, v),
            None => self.animated.remove(&node),
        };
        self.mark(node, false);
        true
    }

    /// Como [`Self::set_animated`], para propiedades personalizadas (nombre y valor computado).
    pub fn set_animated_custom(&mut self, node: NodeId, values: Option<Rc<[AnimatedCustom]>>) -> bool {
        if values.as_deref() == self.animated_custom.get(&node).map(|v| &**v) {
            return false;
        }
        match values {
            Some(v) => self.animated_custom.insert(node, v),
            None => self.animated_custom.remove(&node),
        };
        self.mark(node, false);
        true
    }

    /// Como [`Self::set_animated`] y [`Self::set_animated_custom`] a la vez, sobre un
    /// pseudoelemento.
    pub fn set_animated_pseudo(
        &mut self,
        node: NodeId,
        pseudo: PseudoElement,
        values: Option<Rc<[PropertyValue]>>,
        custom: Option<Rc<[AnimatedCustom]>>,
    ) -> bool {
        let old = self.animated_pseudo.get(&(node, pseudo));
        if old.and_then(|a| a.values.as_deref()) == values.as_deref() && old.and_then(|a| a.custom.as_deref()) == custom.as_deref() {
            return false;
        }
        if values.is_none() && custom.is_none() {
            self.animated_pseudo.remove(&(node, pseudo));
        } else {
            self.animated_pseudo.insert((node, pseudo), Animated { values, custom });
        }
        self.mark(node, false);
        true
    }

    /// Las propiedades registradas que valen ahora.
    pub fn set_url_resolver(&mut self, resolver: UrlResolver) {
        self.url_resolver = Some(resolver);
    }

    pub fn registry(&self) -> Rc<Registry> {
        self.registry.clone()
    }

    // --- Calculo ---

    /// Nodos pendientes por los que empezar, de menor a mayor profundidad. Si recorrer sus
    /// ancestros saldria demasiado caro, se pasa al recalculo completo.
    fn dirty_roots(&mut self, doc: &Document) -> Vec<(usize, NodeId, bool)> {
        let mut roots = Vec::new();
        let mut steps = 0;
        let shadow = doc.has_shadow_trees();
        for (n, subtree) in &self.dirty.nodes {
            let depth = if shadow {
                let mut d = 0;
                let mut cur = doc.flat_parent(*n);
                while let Some(p) = cur {
                    d += 1;
                    cur = doc.flat_parent(p);
                }
                d
            } else {
                doc.ancestors(*n).count()
            };
            steps += depth;
            if steps > MAX_INCREMENTAL_STEPS {
                self.invalidate_all();
                return Vec::new();
            }
            roots.push((depth, *n, *subtree));
        }
        roots.sort_unstable_by_key(|r| (r.0, r.1));
        roots
    }

    /// Recalcula los estilos pendientes. Con el motor recien creado, los de todo el documento.
    pub fn restyle(&mut self, doc: &Document, state: &dyn ElementState) -> RestyleStats {
        let stats = self.restyle_pass(doc, state);
        // La raiz decide cuanto miden `vw` y `vh`, y eso solo se sabe tras calcular su estilo.
        let inset = self.root_inset(doc);
        if inset == self.unit_inset {
            return stats;
        }
        self.unit_inset = inset;
        if !self.viewport_used {
            return stats;
        }
        self.invalidate_all();
        self.restyle_pass(doc, state)
    }

    /// Como Chrome: con `overflow: scroll` o el hueco de la barra reservado en la raiz, las
    /// unidades de viewport no la cuentan (`100vw` no desborda a lo ancho).
    fn root_inset(&self, doc: &Document) -> (f32, f32) {
        let Some(d) = doc.document_element().and_then(|r| self.data.get(&r)) else { return (0.0, 0.0) };
        let (l, bar) = (&d.style.layout, self.device.scrollbar_width);
        let x = match d.style.misc.scrollbar_gutter {
            ScrollbarGutter::StableBothEdges => 2.0 * bar,
            ScrollbarGutter::Stable => bar,
            ScrollbarGutter::Auto if l.overflow_y == Overflow::Scroll => bar,
            ScrollbarGutter::Auto => 0.0,
        };
        (x, if l.overflow_x == Overflow::Scroll { bar } else { 0.0 })
    }

    /// El dispositivo con el que se resuelven los valores: el real, sin lo que ocupan las barras
    /// de la raiz. Las consultas de medios siguen viendo el viewport entero.
    fn unit_device(&self) -> Device {
        let (x, y) = self.unit_inset;
        Device { width: (self.device.width - x).max(0.0), height: (self.device.height - y).max(0.0), ..self.device.clone() }
    }

    /// La pasada en que la primera regla mueve un pseudoelemento puede traer tambien el cambio
    /// que ha de transicionar: antes de calcularla se guardan los estilos que tienen.
    fn keep_prior_pseudos(&mut self, stylist: &Stylist) {
        let moves = stylist.moves_pseudos || self.scoped.built.values().any(|s| s.moves_pseudos);
        if moves && !self.moved_pseudos {
            let all = self.data.iter().flat_map(|(n, d)| d.pseudos.iter().map(|p| ((*n, p.0), p.1.clone())));
            let all: FastMap<(NodeId, PseudoElement), Rc<ComputedStyle>> = all.collect();
            self.prior_pseudos = (!all.is_empty()).then(|| Box::new(all));
        }
        self.moved_pseudos = moves;
    }

    /// Los estilos que tenian los pseudoelementos antes de la pasada en que alguna hoja empezo a
    /// moverlos. Se entregan una vez.
    pub fn take_prior_pseudos(&mut self) -> Option<PriorPseudos> {
        self.prior_pseudos.take()
    }

    /// Marca los `<img>` cuyo `<picture>` elige por `media`: pueden tocarles otro ancho y alto.
    fn mark_pictured(&mut self, doc: &Document) {
        let images: Vec<NodeId> = self.data.keys().copied().filter(|n| doc.element(*n).is_some_and(|e| e.is_html("img")) && picks_by_media(doc, *n)).collect();
        for img in images {
            self.mark(img, false);
        }
    }

    fn restyle_pass(&mut self, doc: &Document, state: &dyn ElementState) -> RestyleStats {
        if std::mem::take(&mut self.sources_stale) {
            self.mark_pictured(doc);
        }
        let stylist = self.ensure_stylist(doc);
        self.scoped.ensure(doc, &self.device);
        let scoped = self.scoped.built.clone();
        self.resolve_implicit_roots(doc, &stylist);
        self.keep_prior_pseudos(&stylist);
        for (parent, repeated) in std::mem::take(&mut self.dirty.parents) {
            if repeated {
                let children: Vec<NodeId> = doc.children(parent).collect();
                for c in children {
                    self.mark_sibling(doc, c);
                }
            }
        }
        if !self.dirty.has_anchors.is_empty() || !self.dirty.sibling_scans.is_empty() {
            let s = self.deps_stylist().unwrap_or_else(|| stylist.clone());
            self.mark_has_subjects(doc, &s);
            self.mark_sibling_subjects(doc, &s);
        }
        if let Some(g) = self.style_gate.as_mut().filter(|_| std::mem::take(&mut self.gate_sweep)) {
            g.admitted.retain(|n, _| doc.get(*n).is_some());
        }
        if !self.dirty.all && self.dirty.nodes.is_empty() {
            return RestyleStats::default();
        }
        self.loose.styles.clear();
        let mut roots = self.dirty_roots(doc);
        if self.needs_sweep || self.dirty.all {
            self.containers.retain(|n, _| doc.get(*n).is_some());
            self.animated.retain(|n, _| doc.get(*n).is_some());
            self.animated_custom.retain(|n, _| doc.get(*n).is_some());
            self.animated_pseudo.retain(|k, _| doc.get(k.0).is_some());
            self.data.retain(|n, _| doc.get(*n).is_some());
            self.needs_sweep = false;
        }
        self.stamp = self.stamp.wrapping_add(1);
        let stamp = self.stamp;
        let dirty = std::mem::take(&mut self.dirty);
        self.prev_generation = self.generation;
        self.generation = NEXT_GENERATION.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let removed = self.removed.replace(Vec::new());
        let mut restyled = if dirty.all { None } else { removed };
        if dirty.all {
            self.cache.map.clear();
            self.cache.recent.clear();
            self.viewport_used = false;
        }
        let device = self.unit_device();
        let registry = self.registry.clone();
        let initial = ComputedStyle::initial();
        let var_budget = Cell::new(MAX_PASS_VAR_BYTES);
        let viewport_used = Cell::new(false);
        let quirks = doc.quirks_mode == QuirksMode::Quirks;
        let mut cx_visited = MatchContext::new(doc, state);
        cx_visited.visited = VisitedMode::Revealed;
        let root = doc.document_element();
        let mut pass = Pass {
            doc,
            stylist: &stylist,
            scoped: &scoped,
            implicit: &self.implicit,
            scope_roots: RootCache::default(),
            state,
            cx: MatchContext::new(doc, state),
            cx_visited,
            env: CascadeEnv {
                device: &device,
                initial: &initial,
                base: &self.base,
                var_budget: &var_budget,
                viewport_used: &viewport_used,
                registry: &registry,
            },
            quirks,
            cache: &mut self.cache,
            inline: &mut self.inline,
            urls: self.url_resolver.as_ref(),
            containers: &self.containers,
            relative_results: RefCell::default(),
            starting: false,
            matched_starting: false,
            animated: &self.animated,
            animated_custom: &self.animated_custom,
            animated_pseudo: &self.animated_pseudo,
            pseudo_extra: None,
            extra_hints: &self.extra_hints,
            style_gate: &self.style_gate,
            filter: AncestorFilter::default(),
            use_filter: true,
            scratch: Scratch::default(),
            candidates: Vec::new(),
            matched: Vec::new(),
            root_font: root.and_then(|r| self.data.get(&r)).map(|d| d.style.font.clone()),
            root_base_font: root.and_then(|r| self.data.get(&r)).and_then(root_base_font),
            stats: RestyleStats::default(),
            names: Names::get(),
        };
        let data = &mut self.data;

        // En la pasada completa los estilos anteriores siguen ahi para reutilizar los que no
        // cambien; al final se retiran los de elementos que ya no se visitaron.
        if dirty.all {
            roots = root.map(|r| (0, r, true)).into_iter().collect();
        }

        let mut stack: Vec<Work> = Vec::new();
        let mut var_diffs = crate::custom::VarDiffs::default();
        for (_, start, subtree) in roots {
            // Ya recalculado en esta pasada al propagar un cambio de su padre.
            if data.get(&start).is_some_and(|d| d.stamp == stamp && (d.forced || !subtree)) {
                continue;
            }
            let Some(parent) = doc.flat_parent(start) else { continue };
            if !doc.is_connected(start) {
                continue;
            }
            // Dentro de un subarbol sin caja no se calcula nada.
            let parent_is_element = doc.element(parent).is_some();
            let parent_shown = data.get(&parent).is_some_and(|d| d.style.layout.display != Display::None);
            if parent_is_element && !parent_shown {
                continue;
            }
            pass.filter.clear();
            let mut up = doc.flat_parent(start);
            while let Some(a) = up {
                if let Some(e) = doc.element(a) {
                    pass.filter.push(e);
                }
                up = doc.flat_parent(a);
            }
            stack.push(Work::Enter(start, subtree));
            while let Some(work) = stack.pop() {
                let (node, force) = match work {
                    Work::Enter(n, f) => (n, f),
                    Work::Leave(n) => {
                        if let Some(e) = doc.element(n) {
                            pass.filter.pop(e);
                        }
                        continue;
                    }
                    Work::Inherit(n, change) => {
                        // Cambiar `--x` o `visibility` en un antepasado no recalcula todo su
                        // subarbol: lo que no los usa solo copia los valores nuevos.
                        let Some(e) = doc.element(n) else { continue };
                        let Some(parent) = doc.flat_parent(n).and_then(|p| data.get(&p)).map(|p| p.style.clone()) else { continue };
                        let Some(d) = data.get_mut(&n) else { continue };
                        let own_vars = d.own_vars.clone();
                        let take = |s: &Rc<ComputedStyle>, from: &ComputedStyle, old: &Rc<CustomMap>, main: bool| {
                            let mut c = (**s).clone();
                            let inherited = || CustomMap::heritable(&from.custom);
                            let followed = CustomMap::heritable(old);
                            match (&own_vars, main) {
                                // Sus variables propias (no usan las que cambiaron) sobre las nuevas.
                                (Some(own), true) => c.custom = crate::cascade::custom_over(&from.custom, own, &registry),
                                // Sin propias, el mapa es el del padre.
                                (None, true) => c.custom = inherited(),
                                _ if Rc::ptr_eq(&c.custom, &followed) || c.custom == followed => c.custom = inherited(),
                                _ => {}
                            }
                            for (i, id) in crate::cascade::INDEPENDENT.iter().enumerate() {
                                if change.1 & (1 << i) != 0 {
                                    c.copy_from(*id, from);
                                }
                            }
                            c
                        };
                        let old_custom = d.style.custom.clone();
                        let style = take(&d.style, &parent, &old_custom, true);
                        if style == *d.style {
                            continue;
                        }
                        let style = Rc::new(style);
                        // Pseudoelementos y estilo de visitado heredan del elemento.
                        for p in &mut d.pseudos {
                            p.1 = Rc::new(take(&p.1, &style, &old_custom, false));
                        }
                        if let Some(v) = &d.visited {
                            d.visited = Some(Rc::new(take(v, &style, &old_custom, false)));
                        }
                        // Con variables propias, a sus hijos solo les llegan las que no tapa.
                        let vars: Rc<[u32]> = if own_vars.is_some() && !change.0.is_empty() {
                            CustomMap::heritable(&style.custom).changed_vars(&CustomMap::heritable(&old_custom), &mut var_diffs).into()
                        } else {
                            change.0.clone()
                        };
                        d.style = style;
                        d.stamp = stamp;
                        d.forced = false;
                        note(&mut restyled, n);
                        if d.style.layout.display == Display::None {
                            continue;
                        }
                        pass.filter.push(e);
                        stack.push(Work::Leave(n));
                        let first = stack.len();
                        stack.extend(doc.flat_children(n).filter(|c| doc.element(*c).is_some()).map(|c| {
                            // Este elemento solo cambio en eso: sus hijos lo toman igual aunque pidan
                            // con `inherit` lo que no se hereda.
                            let change = (vars.clone(), change.1, true);
                            if data.get(&c).is_some_and(|d| takes_inherited(d, &change, stamp, dirty.nodes.contains_key(&c))) {
                                Work::Inherit(c, change)
                            } else {
                                Work::Enter(c, false)
                            }
                        }));
                        stack[first..].reverse();
                        continue;
                    }
                };
                let Some(e) = doc.element(node) else { continue };
                let parents = match doc.flat_parent(node).and_then(|p| data.get(&p)) {
                    Some(p) => ParentStyles { style: Some(p.style.clone()), base: p.base.clone(), visited: p.visited.clone() },
                    None => ParentStyles::default(),
                };
                let mut new = pass.compute(data, node, e, &parents, None);
                new.stamp = stamp;
                let old = data.get(&node);
                // Si nada cambio se conserva el `Rc` anterior: quien compare punteros no ve cambio.
                if let Some(old) = old {
                    if *old.style == *new.style {
                        new.style = old.style.clone();
                    } else if !Rc::ptr_eq(&old.style.custom, &new.style.custom) && old.style.custom == new.style.custom {
                        // Las mismas variables: el mapa de antes, que es el que conocen los hijos,
                        // y compararlo con el suyo sigue costando un puntero.
                        Rc::make_mut(&mut new.style).custom = old.style.custom.clone();
                    }
                    if let (Some(a), Some(b)) = (&old.base, &new.base)
                        && (Rc::ptr_eq(a, b) || **a == **b)
                    {
                        new.base = Some(a.clone());
                    }
                    if let (Some(a), Some(b)) = (&old.visited, &new.visited)
                        && **a == **b
                    {
                        new.visited = Some(a.clone());
                    }
                }
                let same = |a: &Option<Rc<ComputedStyle>>, b: &Option<Rc<ComputedStyle>>| match (a, b) {
                    (None, None) => true,
                    (Some(a), Some(b)) => Rc::ptr_eq(a, b),
                    _ => false,
                };
                let changed = old.is_none_or(|o| !Rc::ptr_eq(&o.style, &new.style) || !same(&o.visited, &new.visited) || !same(&o.base, &new.base));
                // Las unidades `rem` de todo el documento dependen de la fuente de la raiz.
                let base_font = |d: &ElementData| d.base.as_ref().unwrap_or(&d.style).font.clone();
                let force = force || (root == Some(node) && old.is_some_and(|o| o.style.font != new.style.font || base_font(o) != base_font(&new)));
                new.forced = force;
                let was_shown = old.is_some_and(|o| o.style.layout.display != Display::None);
                let shown = new.style.layout.display != Display::None;
                // Si de lo que pueden tomar los hijos no cambio nada, solo se recalculan los
                // que dependen de algo mas (un `inherit` de una propiedad no heredada).
                let heritable = old.is_some_and(|o| {
                    same_heritable(&o.style, &new.style)
                        && same(&o.visited, &new.visited)
                        && same_heritable(o.base.as_ref().unwrap_or(&o.style), new.base.as_ref().unwrap_or(&new.style))
                });
                // Solo cambiaron las variables que se heredan: cuales.
                // Si solo cambiaron variables o propiedades independientes, cuales.
                let inherited = match old {
                    Some(o) if !heritable && same(&o.visited, &new.visited) && !skewed_base(o) && !skewed_base(&new) => {
                        inherit_change(&o.style, &new.style, &mut var_diffs)
                    }
                    _ => None,
                }
                .filter(|c| !c.0.is_empty() || c.1 != 0);
                let containers = old.is_some_and(|o| {
                    // Con unidades relativas en alguna condicion, tambien cuenta su fuente.
                    let font = pass.stylist.relative_containers && new.style.layout.container_type != ContainerType::Normal && o.style.font != new.style.font;
                    font || o.style.layout.container_type != new.style.layout.container_type
                        || o.style.layout.container_name != new.style.layout.container_name
                        || (new.style.layout.container_type != ContainerType::Normal && takes_size_containment(&o.style) != takes_size_containment(&new.style))
                });
                data.insert(node, new);
                note(&mut restyled, node);
                if !shown {
                    if was_shown {
                        for d in doc.flat_descendants(node) {
                            if data.remove(&d).is_some() {
                                note(&mut restyled, d);
                            }
                        }
                    }
                    continue;
                }
                if force || changed {
                    pass.filter.push(e);
                    stack.push(Work::Leave(node));
                    let first = stack.len();
                    // Un hijo sin estilo previo (por ejemplo, recien mostrado) arrastra su subarbol.
                    let all = force || !was_shown || !heritable || containers;
                    let deep = force || !was_shown || containers;
                    stack.extend(
                        doc.flat_children(node).filter(|c| doc.element(*c).is_some()).filter(|c| all || data.get(c).is_none_or(|d| d.parent_dep)).map(|c| {
                            if let Some(change) = inherited.as_ref().filter(|_| !deep)
                                && data.get(&c).is_some_and(|d| takes_inherited(d, change, stamp, dirty.nodes.contains_key(&c)))
                            {
                                Work::Inherit(c, change.clone())
                            } else {
                                Work::Enter(c, deep)
                            }
                        }),
                    );
                    stack[first..].reverse();
                }
            }
        }
        let stats = pass.stats;
        for cx in [&pass.cx, &pass.cx_visited] {
            for (p, bits) in cx.take_sibling_parents() {
                *self.sibling_parents.entry(p).or_insert(0) |= bits;
            }
        }
        if self.history.len() == RESTYLE_HISTORY {
            self.history.pop_front();
        }
        self.history.push_back((self.prev_generation, restyled.as_deref().map(Rc::from)));
        self.restyled = restyled;
        self.viewport_used |= viewport_used.get();
        if dirty.all {
            // Lo que no se visito en la pasada completa ya no esta en el arbol o no tiene caja.
            self.data.retain(|_, d| d.stamp == stamp);
        }
        stats
    }

    /// Numero de la ultima pasada de [`restyle`](Self::restyle) que recalculo algo. Es
    /// distinto en cada pasada y en cada motor; 0 antes de la primera.
    pub fn restyle_generation(&self) -> u64 {
        self.generation
    }

    /// Elementos cuyo estilo pudo cambiar en la ultima pasada que recalculo algo: los
    /// recalculados y los que perdieron su estilo (por quedar sin caja o salir del arbol).
    /// Solo si `since` es la pasada anterior a esa, para que quien la use no se salte
    /// ninguna. `None` si fue una pasada completa, si se recalcularon demasiados elementos
    /// o si `since` no es la anterior: entonces hay que revisar todos.
    pub fn restyled_since(&self, since: u64) -> Option<&[NodeId]> {
        if since != self.prev_generation || self.generation == 0 {
            return None;
        }
        self.restyled.as_deref()
    }

    /// Como [`StyleEngine::restyled_since`], aunque desde `since` haya habido varias pasadas
    /// (hasta unas pocas, con pocos elementos): todos los que pudieron cambiar, sin repetir.
    pub fn restyled_after(&self, since: u64) -> Option<Vec<NodeId>> {
        if self.generation == 0 {
            return None;
        }
        if since == self.generation {
            return Some(Vec::new());
        }
        // Cada pasada que cambia la generacion queda en la lista, seguidas.
        let start = self.history.iter().rposition(|h| h.0 == since)?;
        let mut out: Vec<NodeId> = Vec::new();
        for (_, list) in self.history.iter().skip(start) {
            out.extend_from_slice(list.as_deref()?);
            if out.len() > MAX_RESTYLED_LIST {
                return None;
            }
        }
        if start + 1 < self.history.len() {
            out.sort_unstable();
            out.dedup();
        }
        Some(out)
    }

    /// Estilo computado de un elemento con caja. `None` para nodos que no son elementos, para
    /// los que estan dentro de un subarbol `display: none` o si falta llamar a `restyle`.
    pub fn style(&self, node: NodeId) -> Option<Rc<ComputedStyle>> {
        self.data.get(&node).map(|d| d.style.clone())
    }

    /// Como [`StyleEngine::style`], sin los valores de animaciones y transiciones en curso.
    pub fn base_style(&self, node: NodeId) -> Option<Rc<ComputedStyle>> {
        self.data.get(&node).map(|d| d.base.as_ref().unwrap_or(&d.style).clone())
    }

    /// Los pseudoelementos de `node` que tienen estilo propio.
    pub fn pseudos(&self, node: NodeId) -> impl Iterator<Item = PseudoElement> + '_ {
        self.data.get(&node).into_iter().flat_map(|d| d.pseudos.iter().map(|p| p.0))
    }

    /// Como [`StyleEngine::base_style`], de un pseudoelemento con estilo propio.
    pub fn base_pseudo_style(&self, node: NodeId, pseudo: PseudoElement) -> Option<Rc<ComputedStyle>> {
        let d = self.data.get(&node)?;
        let base = d.pseudo_base.iter().find(|p| p.0 == pseudo);
        base.or_else(|| d.pseudos.iter().find(|p| p.0 == pseudo)).map(|p| p.1.clone())
    }

    /// Estilo de un pseudoelemento. `::before` y `::after` solo existen si generan contenido;
    /// `::marker` siempre que el elemento sea un elemento de lista.
    pub fn pseudo_style(&self, node: NodeId, pseudo: PseudoElement) -> Option<Rc<ComputedStyle>> {
        let d = self.data.get(&node)?;
        if let Some(p) = d.pseudos.iter().find(|p| p.0 == pseudo) {
            return Some(p.1.clone());
        }
        let implied = match pseudo {
            PseudoElement::Marker => d.style.layout.display == Display::ListItem,
            PseudoElement::Before | PseudoElement::After | PseudoElement::Unknown => false,
            _ => true,
        };
        implied.then(|| Rc::new(ComputedStyle::inheriting(&d.style, &ComputedStyle::initial())))
    }

    /// Estilo de un pseudoelemento solo si alguna regla lo selecciona.
    pub fn matched_pseudo_style(&self, node: NodeId, pseudo: PseudoElement) -> Option<Rc<ComputedStyle>> {
        self.data.get(&node)?.pseudos.iter().find(|p| p.0 == pseudo).map(|p| p.1.clone())
    }

    /// Colores con los que pintar un elemento afectado por `:visited`. `None` si no lo esta.
    /// El alfa es siempre el del estilo normal, para que no revele nada.
    pub fn visited_colors(&self, node: NodeId) -> Option<VisitedColors> {
        let d = self.data.get(&node)?;
        let (v, n) = (d.visited.as_ref()?, &d.style);
        let pick = |get: fn(&ComputedStyle) -> &crate::color::Color| {
            let visited = v.resolve_color(get(v));
            visited.with_alpha(n.resolve_color(get(n)).alpha)
        };
        let caret = |s: &ComputedStyle| match &s.inherited.caret_color {
            AutoColor::Auto => None,
            AutoColor::Color(c) => Some(s.resolve_color(c)),
        };
        Some(VisitedColors {
            color: pick(|s| &s.text.color),
            background_color: pick(|s| &s.background.background_color),
            border_colors: [
                pick(|s| &s.surround.border_top_color),
                pick(|s| &s.surround.border_right_color),
                pick(|s| &s.surround.border_bottom_color),
                pick(|s| &s.surround.border_left_color),
            ],
            outline_color: pick(|s| &s.surround.outline_color),
            text_decoration_color: pick(|s| &s.misc.text_decoration_color),
            column_rule_color: pick(|s| &s.misc.column_rule_color),
            caret_color: caret(v).map(|c| c.with_alpha(caret(n).map_or(c.alpha, |n| n.alpha))),
        })
    }

    /// Estilo computado de cualquier elemento conectado, aunque no tenga caja. Para
    /// `getComputedStyle`; no guarda el resultado. Siempre trata los enlaces como no visitados.
    pub fn computed_style(
        &mut self,
        doc: &Document,
        state: &dyn ElementState,
        node: NodeId,
        extra: Option<&Rc<DeclarationBlock>>,
    ) -> Option<Rc<ComputedStyle>> {
        self.one_off_style(doc, state, node, None, extra, false)
    }

    /// Como [`StyleEngine::computed_style`], de un pseudoelemento con `extra` encima y sin
    /// animaciones: para resolver un fotograma clave.
    pub fn computed_pseudo_style(
        &mut self,
        doc: &Document,
        state: &dyn ElementState,
        node: NodeId,
        pseudo: PseudoElement,
        extra: &Rc<DeclarationBlock>,
    ) -> Option<Rc<ComputedStyle>> {
        self.one_off_style(doc, state, node, Some(pseudo), Some(extra), false)
    }

    /// Alguna hoja declara transiciones o animaciones en pseudoelementos: sin ninguna, no hay
    /// que mirar los suyos.
    pub fn animates_pseudos(&self) -> bool {
        self.stylist.as_ref().is_some_and(|s| s.moves_pseudos) || self.scoped.built.values().any(|s| s.moves_pseudos)
    }

    /// Hay reglas de `@starting-style` en alguna hoja.
    pub fn has_starting_styles(&self) -> bool {
        self.stylist.as_ref().is_some_and(|s| s.has_starting) || self.scoped.built.values().any(|s| s.has_starting)
    }

    /// El estilo del que parten las transiciones de `node` cuando no tenia ninguno: la cascada
    /// con las reglas de `@starting-style`, heredando del padre sin animaciones. `None` si no le
    /// alcanza ninguna.
    pub fn starting_style(&mut self, doc: &Document, state: &dyn ElementState, node: NodeId) -> Option<Rc<ComputedStyle>> {
        self.one_off_style(doc, state, node, None, None, true)
    }

    /// Como [`StyleEngine::starting_style`], de un pseudoelemento.
    pub fn starting_pseudo_style(&mut self, doc: &Document, state: &dyn ElementState, node: NodeId, pseudo: PseudoElement) -> Option<Rc<ComputedStyle>> {
        self.one_off_style(doc, state, node, Some(pseudo), None, true)
    }

    fn one_off_style(
        &mut self,
        doc: &Document,
        state: &dyn ElementState,
        node: NodeId,
        pseudo: Option<PseudoElement>,
        extra: Option<&Rc<DeclarationBlock>>,
        starting: bool,
    ) -> Option<Rc<ComputedStyle>> {
        doc.element(node)?;
        if pseudo.is_none()
            && extra.is_none()
            && !starting
            && let Some(d) = self.data.get(&node)
        {
            return Some(d.style.clone());
        }
        if !doc.is_connected(node) {
            return None;
        }
        let stylist = self.ensure_stylist(doc);
        self.scoped.ensure(doc, &self.device);
        let scoped = self.scoped.built.clone();
        self.resolve_implicit_roots(doc, &stylist);
        // Lo ya calculado de lo que no tiene caja sirve mientras no cambie nada.
        let keep = extra.is_none() && !starting && !self.dirty.all && self.dirty.nodes.is_empty();
        if !keep || self.loose.version != doc.version() {
            self.loose.styles.clear();
            self.loose.version = doc.version();
        }
        if keep
            && pseudo.is_none()
            && let Some(s) = self.loose.styles.get(&node)
        {
            return Some(s.0.clone());
        }
        // Ancestros sin estilo, del mas lejano al propio nodo (en el arbol aplanado).
        let mut chain = vec![node];
        // Sin animaciones: para un fotograma clave y para el estilo de partida.
        let plain = extra.is_some() || starting;
        let mut cur = doc.flat_parent(node);
        while let Some(a) = cur {
            if doc.element(a).is_none() || self.data.contains_key(&a) || self.loose.styles.contains_key(&a) {
                break;
            }
            chain.push(a);
            cur = doc.flat_parent(a);
        }
        let device = self.unit_device();
        let registry = self.registry.clone();
        let initial = ComputedStyle::initial();
        let var_budget = Cell::new(MAX_PASS_VAR_BYTES);
        let viewport_used = Cell::new(false);
        let quirks = doc.quirks_mode == QuirksMode::Quirks;
        let root = doc.document_element();
        let mut pass = Pass {
            doc,
            stylist: &stylist,
            scoped: &scoped,
            implicit: &self.implicit,
            scope_roots: RootCache::default(),
            state,
            cx: MatchContext::new(doc, state),
            cx_visited: MatchContext::new(doc, state),
            env: CascadeEnv {
                device: &device,
                initial: &initial,
                base: &self.base,
                var_budget: &var_budget,
                viewport_used: &viewport_used,
                registry: &registry,
            },
            quirks,
            cache: &mut self.cache,
            inline: &mut self.inline,
            urls: self.url_resolver.as_ref(),
            containers: &self.containers,
            relative_results: RefCell::default(),
            starting: false,
            matched_starting: false,
            animated: &self.animated,
            animated_custom: &self.animated_custom,
            animated_pseudo: &self.animated_pseudo,
            pseudo_extra: None,
            extra_hints: &self.extra_hints,
            style_gate: &self.style_gate,
            filter: AncestorFilter::default(),
            use_filter: true,
            scratch: Scratch::default(),
            candidates: Vec::new(),
            matched: Vec::new(),
            root_font: root.and_then(|r| self.data.get(&r)).map(|d| match plain {
                true => d.base.as_ref().unwrap_or(&d.style).font.clone(),
                false => d.style.font.clone(),
            }),
            root_base_font: root.filter(|_| !plain).and_then(|r| self.data.get(&r)).and_then(root_base_font),
            stats: RestyleStats::default(),
            names: Names::get(),
        };
        let top = *chain.last()?;
        // Una declaracion de mas (un fotograma clave) se resuelve sin animaciones, tampoco las
        // heredadas.
        let mut parents = match doc.flat_parent(top).and_then(|p| self.data.get(&p)) {
            Some(d) if plain => ParentStyles { style: Some(d.base.as_ref().unwrap_or(&d.style).clone()), ..ParentStyles::default() },
            Some(d) => ParentStyles { style: Some(d.style.clone()), base: d.base.clone(), visited: None },
            None => match doc.flat_parent(top).and_then(|p| self.loose.styles.get(&p)) {
                Some((style, base)) => ParentStyles { style: Some(style.clone()), base: base.clone(), visited: None },
                None => ParentStyles::default(),
            },
        };
        // El filtro de antepasados descarta casi todas las reglas sin comprobarlas, como en
        // `restyle`: sin el, lo que no tiene caja cuesta decenas de veces mas.
        let mut up = doc.flat_parent(top);
        while let Some(a) = up {
            if let Some(e) = doc.element(a) {
                pass.filter.push(e);
            }
            up = doc.flat_parent(a);
        }
        let mut result = None;
        for n in chain.into_iter().rev() {
            let e = doc.element(n)?;
            let block = extra.filter(|_| n == node);
            pass.starting = starting && n == node;
            pass.pseudo_extra = pseudo.zip(block).map(|(p, b)| (p, b.clone()));
            let d = pass.compute(&self.data, n, e, &parents, block.filter(|_| pseudo.is_none()));
            parents.style = Some(d.style.clone());
            if keep && !self.data.contains_key(&n) && self.loose.styles.len() < MAX_LOOSE {
                self.loose.styles.insert(n, (d.style.clone(), d.base.clone()));
            }
            parents.base = d.base;
            pass.filter.push(e);
            result = match pseudo.filter(|_| n == node) {
                Some(p) => d.pseudos.into_iter().find(|x| x.0 == p).map(|x| x.1),
                None => Some(d.style),
            };
        }
        for cx in [&pass.cx, &pass.cx_visited] {
            for (p, bits) in cx.take_sibling_parents() {
                *self.sibling_parents.entry(p).or_insert(0) |= bits;
            }
        }
        result.filter(|_| !starting || pass.matched_starting)
    }

    /// El estilo de un trozo de un subtitulo de `video` (`::cue` y `::cue(...)`), hijo de
    /// `parent`: el de su nodo padre o, para la entrada entera, el que ponga quien pinta.
    pub fn cue_style(
        &self,
        doc: &Document,
        state: &dyn ElementState,
        video: NodeId,
        node: &crate::cue::CueTarget,
        parent: &Rc<ComputedStyle>,
    ) -> Rc<ComputedStyle> {
        let (Some(stylist), Some(e)) = (self.stylist.as_ref(), doc.element(video)) else { return parent.clone() };
        let initial = ComputedStyle::initial();
        let var_budget = Cell::new(MAX_PASS_VAR_BYTES);
        let viewport_used = Cell::new(false);
        let root = doc.document_element().and_then(|r| self.data.get(&r));
        let (mut cache, mut inline) = (StyleCache::default(), InlineCache::default());
        let device = self.unit_device();
        let root_font = root.map(|d| d.style.font.clone());
        let mut pass = Pass {
            doc,
            stylist,
            scoped: &self.scoped.built,
            implicit: &self.implicit,
            scope_roots: RootCache::default(),
            state,
            cx: MatchContext::new(doc, state),
            cx_visited: MatchContext::new(doc, state),
            env: CascadeEnv {
                device: &device,
                initial: &initial,
                base: &self.base,
                var_budget: &var_budget,
                viewport_used: &viewport_used,
                registry: &self.registry,
            },
            quirks: doc.quirks_mode == QuirksMode::Quirks,
            cache: &mut cache,
            inline: &mut inline,
            urls: self.url_resolver.as_ref(),
            containers: &self.containers,
            relative_results: RefCell::default(),
            starting: false,
            matched_starting: false,
            animated: &self.animated,
            animated_custom: &self.animated_custom,
            animated_pseudo: &self.animated_pseudo,
            pseudo_extra: None,
            extra_hints: &self.extra_hints,
            style_gate: &self.style_gate,
            filter: AncestorFilter::default(),
            use_filter: false,
            scratch: Scratch::default(),
            candidates: Vec::new(),
            matched: Vec::new(),
            root_font: None,
            root_base_font: None,
            stats: RestyleStats::default(),
            names: Names::get(),
        };
        pass.match_rules(&self.data, video, e, false);
        let (mut list, mut fonts, mut timed) = (Vec::new(), Vec::new(), false);
        for &(pseudo, i, stylist, depth, proximity) in &pass.matched {
            let rule = &stylist.rules[i as usize];
            let applies = pseudo == Some(PseudoElement::Cue)
                && match &rule.selector().cue {
                    // `::cue` sin argumento es la entrada entera.
                    None => node.tag.is_empty(),
                    Some(arg) => crate::cue::matches(arg, node),
                };
            if applies {
                Pass::apply(&mut list, rule, depth, proximity);
                if rule.selector().cue.as_ref().is_some_and(|a| crate::cue::depends_on_time(a)) {
                    timed = true;
                } else {
                    Pass::apply(&mut fonts, rule, depth, proximity);
                }
            }
        }
        Applied::sort(&mut list);
        let input = ElementInput {
            parent: Some(parent),
            root_font: root_font.as_ref(),
            container: (None, None),
            animated: None,
            animated_custom: None,
            pseudo: true,
            no_contents: false,
        };
        let style = pass.style_from(&list, &input, false);
        if !timed {
            return style;
        }
        // Con `:past` y `:future` no se cambia la letra (WebVTT): sale de las demas reglas.
        Applied::sort(&mut fonts);
        let mut own = (*style).clone();
        own.font = pass.style_from(&fonts, &input, false).font.clone();
        Rc::new(own)
    }

    // --- Recursos ---

    pub fn keyframes(&self, name: &str) -> Option<Rc<KeyframesRule>> {
        self.stylist.as_ref()?.keyframes.get(name).cloned()
    }

    /// Reglas `@font-face` activas, en orden de aparicion. Disponible tras `restyle`.
    pub fn font_faces(&self) -> Vec<Rc<FontFaceRule>> {
        self.stylist.as_ref().map(|s| s.font_faces.clone()).unwrap_or_default()
    }

    /// URL de las imagenes que usan los estilos calculados, sin repetir.
    pub fn referenced_images(&self) -> Vec<UrlRef> {
        let mut seen = HashSet::new();
        let mut out = Vec::new();
        let mut styles: HashSet<*const ComputedStyle> = HashSet::new();
        for d in self.data.values() {
            for s in std::iter::once(&d.style).chain(d.pseudos.iter().map(|p| &p.1)) {
                if styles.insert(Rc::as_ptr(s)) {
                    s.image_urls(&mut |u| {
                        if seen.insert(u.clone()) {
                            out.push(u.clone());
                        }
                    });
                }
            }
        }
        out
    }

    /// Numero de elementos con estilo y bytes aproximados que ocupan sus estilos, contando
    /// una sola vez cada estilo y cada grupo compartido.
    pub fn memory_usage(&self) -> (usize, usize) {
        let mut styles: HashSet<*const ComputedStyle> = HashSet::new();
        let mut groups: HashSet<usize> = HashSet::new();
        let mut bytes = self.data.len() * std::mem::size_of::<(NodeId, ElementData)>();
        let mut add = |s: &Rc<ComputedStyle>| {
            if styles.insert(Rc::as_ptr(s)) {
                bytes += std::mem::size_of::<ComputedStyle>() + 16;
                s.for_each_group(&mut |ptr, size| {
                    if groups.insert(ptr) {
                        bytes += size + 16;
                    }
                });
            }
        };
        for d in self.data.values() {
            add(&d.style);
            d.visited.iter().for_each(&mut add);
            d.pseudos.iter().for_each(|p| add(&p.1));
            d.pseudo_base.iter().for_each(|p| add(&p.1));
        }
        (self.data.len(), bytes)
    }
}

/// Valor intermedio de una animacion. Las propiedades que no se pueden interpolar saltan de
/// un valor a otro a mitad de camino.
pub fn interpolate(from: &PropertyValue, to: &PropertyValue, t: f32) -> PropertyValue {
    if let (PropertyValue::visibility(a), PropertyValue::visibility(b)) = (from, to) {
        // `visible` domina mientras dure la transicion.
        let v = match (a, b) {
            (Visibility::Visible, _) if t < 1.0 => *a,
            (_, Visibility::Visible) if t > 0.0 => *b,
            _ => {
                if t < 0.5 {
                    *a
                } else {
                    *b
                }
            }
        };
        return PropertyValue::visibility(v);
    }
    let v = from.lerp(to, t).unwrap_or_else(|| if t < 0.5 { from.clone() } else { to.clone() });
    if (0.0..=1.0).contains(&t) { v } else { in_range(v) }
}

/// Fuera de [0, 1] lo interpolado puede salirse de lo que admite la propiedad, y se queda en el
/// limite. Un `calc()` lo recorta quien lo usa.
fn in_range(v: PropertyValue) -> PropertyValue {
    use crate::LengthPercentage;
    use PropertyValue as V;
    let px = |l: Length| Length(l.0.max(0.0));
    let number = |n: Number| Number(n.0.max(0.0));
    let alpha = |n: Number| Number(n.0.clamp(0.0, 1.0));
    let lp = |l: LengthPercentage| match l {
        LengthPercentage::Px(v) => LengthPercentage::Px(v.max(0.0)),
        LengthPercentage::Percent(v) => LengthPercentage::Percent(v.max(0.0)),
        calc => calc,
    };
    let size = |s: Size| match s {
        Size::Length(l) => Size::Length(lp(l)),
        s => s,
    };
    let auto = |a: AutoLength| match a {
        AutoLength::Length(l) => AutoLength::Length(lp(l)),
        a => a,
    };
    let gap = |g: Spacing| match g {
        Spacing::Length(l) => Spacing::Length(lp(l)),
        g => g,
    };
    let corner = |p: Pair| Pair { x: lp(p.x), y: lp(p.y) };
    match v {
        V::opacity(n) => V::opacity(alpha(n)),
        V::fill_opacity(n) => V::fill_opacity(alpha(n)),
        V::stroke_opacity(n) => V::stroke_opacity(alpha(n)),
        V::stop_opacity(n) => V::stop_opacity(alpha(n)),
        V::flood_opacity(n) => V::flood_opacity(alpha(n)),
        V::flex_grow(n) => V::flex_grow(number(n)),
        V::flex_shrink(n) => V::flex_shrink(number(n)),
        V::stroke_miterlimit(n) => V::stroke_miterlimit(number(n)),
        V::font_size(l) => V::font_size(px(l)),
        V::border_top_width(l) => V::border_top_width(px(l)),
        V::border_right_width(l) => V::border_right_width(px(l)),
        V::border_bottom_width(l) => V::border_bottom_width(px(l)),
        V::border_left_width(l) => V::border_left_width(px(l)),
        V::outline_width(l) => V::outline_width(px(l)),
        V::column_rule_width(l) => V::column_rule_width(px(l)),
        V::webkit_text_stroke_width(l) => V::webkit_text_stroke_width(px(l)),
        V::width(s) => V::width(size(s)),
        V::height(s) => V::height(size(s)),
        V::min_width(s) => V::min_width(size(s)),
        V::min_height(s) => V::min_height(size(s)),
        V::max_width(s) => V::max_width(size(s)),
        V::max_height(s) => V::max_height(size(s)),
        V::flex_basis(s) => V::flex_basis(size(s)),
        V::padding_top(l) => V::padding_top(lp(l)),
        V::padding_right(l) => V::padding_right(lp(l)),
        V::padding_bottom(l) => V::padding_bottom(lp(l)),
        V::padding_left(l) => V::padding_left(lp(l)),
        V::border_top_left_radius(p) => V::border_top_left_radius(corner(p)),
        V::border_top_right_radius(p) => V::border_top_right_radius(corner(p)),
        V::border_bottom_right_radius(p) => V::border_bottom_right_radius(corner(p)),
        V::border_bottom_left_radius(p) => V::border_bottom_left_radius(corner(p)),
        V::row_gap(g) => V::row_gap(gap(g)),
        V::column_gap(g) => V::column_gap(gap(g)),
        V::perspective(a) => V::perspective(auto(a)),
        V::line_height(LineHeight::Number(n)) => V::line_height(LineHeight::Number(n.max(0.0))),
        V::line_height(LineHeight::Length(l)) => V::line_height(LineHeight::Length(l.max(0.0))),
        v => v,
    }
}
