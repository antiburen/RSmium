//! Comparacion de selectores con elementos del DOM, sin recursion sobre el arbol.

use crate::limits::*;
use crate::selector::*;
use crate::util::{FastMap, name_hash};
use rsm_dom::{Atom, Attribute, Document, Element, Namespace, NodeId, XLINK_NAMESPACE, class_bit};
use std::cell::{Cell, RefCell};

/// Estado dinamico de un elemento, que solo conoce quien gestiona la interaccion.
#[derive(Clone, Copy, PartialEq, Eq, Debug, Default)]
pub struct StateFlags(pub u32);

impl StateFlags {
    pub const NONE: Self = Self(0);
    pub const HOVER: Self = Self(1);
    pub const ACTIVE: Self = Self(1 << 1);
    pub const FOCUS: Self = Self(1 << 2);
    pub const FOCUS_VISIBLE: Self = Self(1 << 3);
    pub const FOCUS_WITHIN: Self = Self(1 << 4);
    pub const TARGET: Self = Self(1 << 5);
    /// El enlace esta en el historial. Solo influye en los colores que se pintan.
    pub const VISITED: Self = Self(1 << 6);
    /// El control esta marcado. Solo se consulta junto con `CHECKED_DIRTY`.
    pub const CHECKED: Self = Self(1 << 7);
    /// El usuario o un script cambiaron la marca: manda `CHECKED` y no el atributo.
    pub const CHECKED_DIRTY: Self = Self(1 << 8);
    pub const INDETERMINATE: Self = Self(1 << 9);
    /// El control tiene texto. Solo se consulta junto con `VALUE_DIRTY`.
    pub const HAS_VALUE: Self = Self(1 << 10);
    /// El valor ya no es el del atributo `value`.
    pub const VALUE_DIRTY: Self = Self(1 << 11);
    pub const INVALID: Self = Self(1 << 12);
    pub const OUT_OF_RANGE: Self = Self(1 << 13);
    /// El usuario ya interactuo con el control (`:user-valid`, `:user-invalid`).
    pub const USER_INTERACTED: Self = Self(1 << 14);
    pub const FULLSCREEN: Self = Self(1 << 15);
    pub const MODAL: Self = Self(1 << 16);
    pub const POPOVER_OPEN: Self = Self(1 << 17);
    pub const AUTOFILL: Self = Self(1 << 18);
    pub const PLAYING: Self = Self(1 << 19);
    /// Elemento personalizado aun sin definir.
    pub const UNDEFINED: Self = Self(1 << 20);
    pub const PICTURE_IN_PICTURE: Self = Self(1 << 21);

    pub fn contains(self, other: Self) -> bool {
        self.0 & other.0 == other.0
    }
}

impl std::ops::BitOr for StateFlags {
    type Output = Self;
    fn bitor(self, o: Self) -> Self {
        Self(self.0 | o.0)
    }
}

/// Lo implementa el integrador para responder a las pseudoclases de estado.
pub trait ElementState {
    fn state(&self, node: NodeId) -> StateFlags;

    /// Orden de entrada en la capa superior de un elemento que esta en ella: el que entro
    /// despues se pinta encima.
    fn top_layer_order(&self, node: NodeId) -> u32 {
        let _ = node;
        0
    }
}

/// Ningun elemento tiene estado dinamico.
pub struct NoState;

impl ElementState for NoState {
    fn state(&self, _: NodeId) -> StateFlags {
        StateFlags::NONE
    }
}

/// Nombres que se consultan en cada elemento, ya internados: comparar un atributo con ellos
/// es comparar dos enteros, sin pasar por la tabla de nombres.
#[derive(Clone, Copy)]
#[doc(hidden)] // interno de rsm-css
pub struct Names {
    pub class: Atom,
    pub id: Atom,
    pub style: Atom,
    pub href: Atom,
    pub a: Atom,
    pub area: Atom,
    pub td: Atom,
    pub th: Atom,
}

impl Names {
    pub fn get() -> Self {
        thread_local! {
            static NAMES: Names = Names {
                class: Atom::new("class"),
                id: Atom::new("id"),
                style: Atom::new("style"),
                href: Atom::new("href"),
                a: Atom::new("a"),
                area: Atom::new("area"),
                td: Atom::new("td"),
                th: Atom::new("th"),
            };
        }
        NAMES.with(|n| *n)
    }

    /// Valor de un atributo sin espacio de nombres (como [`Element::attr`]).
    pub fn attr(e: &Element, name: Atom) -> Option<&str> {
        e.attributes.iter().find(|a| a.name == name && a.namespace.is_none()).map(|a| &*a.value)
    }

    pub fn id_of(self, e: &Element) -> Option<&str> {
        Self::attr(e, self.id).filter(|v| !v.is_empty())
    }

    pub fn classes_of(self, e: &Element) -> impl Iterator<Item = &str> {
        Self::attr(e, self.class).unwrap_or("").split_ascii_whitespace()
    }

    pub fn is_link(self, e: &Element) -> bool {
        let tag = match e.namespace {
            Namespace::Html => e.name == self.a || e.name == self.area,
            Namespace::Svg => e.name == self.a,
            Namespace::MathMl | Namespace::Other => false,
        };
        // Un `<a>` de SVG tambien enlaza con `xlink:href`.
        let xlink = |a: &Attribute| e.namespace == Namespace::Svg && a.namespace.is_some_and(|n| n == *XLINK_NAMESPACE);
        tag && e.attributes.iter().any(|a| a.name == self.href && (a.namespace.is_none() || xlink(a)))
    }
}

#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum VisitedMode {
    /// Todos los enlaces cuentan como no visitados. Es lo que ven los scripts y
    /// `getComputedStyle`.
    Hidden,
    /// Los enlaces visitados cumplen `:visited` y no `:link`. Solo para calcular los
    /// colores que se pintan.
    Revealed,
}

pub struct MatchContext<'a> {
    pub doc: &'a Document,
    pub state: &'a dyn ElementState,
    pub quirks: bool,
    pub visited: VisitedMode,
    /// Elemento al que se refiere `:scope` (y `&` sin regla que lo contenga).
    pub scope: Option<NodeId>,
    /// La raiz del alcance de `@scope` con la que se esta comparando; manda sobre `scope`.
    scoped: Cell<Option<NodeId>>,
    /// Raiz de sombra del arbol al que pertenecen las reglas que se comparan (`None` para el
    /// documento): decide `:host`, `::slotted()` y hasta donde suben los combinadores.
    shadow: Cell<Option<NodeId>>,
    steps: Cell<u32>,
    slow_budget: Cell<u64>,
    has_anchor: Cell<Option<NodeId>>,
    /// Posiciones entre hermanos: (indice, indice desde el final, y lo mismo por tipo).
    nth: RefCell<FastMap<NodeId, [u32; 4]>>,
    /// Resultados de `:has()` por selector relativo, ancla y arbol (`:scope` y sombra), validos
    /// mientras viva el contexto (el arbol no cambia mientras se compara). Sin ellos, `A ~ B`
    /// con un `:has()` en `B` recorre el subarbol de cada hermano una y otra vez.
    has_cache: RefCell<FastMap<HasKey, bool>>,
    /// Padres cuyos hijos se compararon con algo que depende de sus hermanos (`:nth-child`,
    /// `:last-child`, `+`, `~`...), con el sentido: como las marcas de Blink, solo esos padres
    /// necesitan mirar a los hermanos cuando se inserta o se quita un hijo. Vease [`SIB_FORWARD`].
    sibling_parents: RefCell<FastMap<NodeId, u8>>,
    names: Names,
}

/// Un hijo depende de su posicion contando desde el principio (`:first-child`, `:nth-child`,
/// `:first-of-type`). Hasta donde llega lo dice la hoja (las dependencias de su indice).
pub const SIB_FORWARD: u8 = 1;
/// Un hijo depende de su posicion contando desde el final (`:last-child`, `:nth-last-child`).
pub const SIB_BACKWARD: u8 = 2;
/// Un hijo se comparo con un `+` o un `~`: depende de que hermanos anteriores cumplen el
/// compuesto de la izquierda, no de cuantos hay.
pub const SIB_ADJACENT: u8 = 4;

/// Selector relativo (direccion), ancla, `:scope` y raiz de sombra.
type HasKey = (usize, NodeId, Option<NodeId>, Option<NodeId>);

/// Resultados de `:has()` que guarda un contexto.
const MAX_HAS_CACHE: usize = 1 << 16;

impl<'a> MatchContext<'a> {
    pub fn new(doc: &'a Document, state: &'a dyn ElementState) -> Self {
        Self {
            doc,
            state,
            quirks: doc.quirks_mode == rsm_dom::QuirksMode::Quirks,
            visited: VisitedMode::Hidden,
            scope: None,
            scoped: Cell::new(None),
            shadow: Cell::new(None),
            steps: Cell::new(0),
            slow_budget: Cell::new(MAX_HAS_STEPS),
            has_anchor: Cell::new(None),
            nth: RefCell::default(),
            has_cache: RefCell::default(),
            sibling_parents: RefCell::default(),
            names: Names::get(),
        }
    }

    /// Apunta que lo que se compara de `node` depende de sus hermanos en el sentido `bits`.
    fn note_siblings(&self, node: NodeId, bits: u8) {
        if let Some(p) = self.doc.get(node).and_then(|n| n.parent()) {
            *self.sibling_parents.borrow_mut().entry(p).or_insert(0) |= bits;
        }
    }

    /// Padres anotados desde la ultima llamada (vease [`SIB_FORWARD`]).
    pub fn take_sibling_parents(&self) -> FastMap<NodeId, u8> {
        std::mem::take(&mut *self.sibling_parents.borrow_mut())
    }

    /// Cuenta un paso de trabajo. `false` cuando hay que abandonar la comparacion.
    fn step(&self) -> bool {
        let n = self.steps.get() + 1;
        self.steps.set(n);
        if n <= 256 {
            return true;
        }
        // Las comparaciones largas gastan ademas un presupuesto comun a toda la pasada.
        let left = self.slow_budget.get();
        self.slow_budget.set(left.saturating_sub(1));
        left > 0 && n < MAX_MATCH_STEPS
    }

    fn element(&self, node: NodeId) -> Option<&'a Element> {
        self.doc.element(node)
    }

    /// Fija el arbol de sombra de las reglas que se van a comparar.
    pub fn set_shadow_scope(&self, root: Option<NodeId>) {
        self.shadow.set(root);
    }

    /// El elemento por encima de `node`; desde el arbol de sombra de las reglas, el anfitrion.
    pub fn parent_element(&self, node: NodeId) -> Option<NodeId> {
        let p = self.doc.get(node)?.parent()?;
        if self.element(p).is_some() {
            return Some(p);
        }
        // Desde la raiz del arbol de sombra se sube al anfitrion (que solo cumple `:host`).
        match self.shadow.get() {
            Some(r) if r == p => self.doc.shadow_host(r),
            _ => None,
        }
    }

    /// Slot del arbol de sombra de las reglas que recibe el nodo (siguiendo los slots anidados).
    fn slot_in_scope(&self, node: NodeId) -> Option<NodeId> {
        let r = self.shadow.get()?;
        let mut s = self.doc.assigned_slot(node)?;
        for _ in 0..crate::limits::MAX_SELECTOR_DEPTH {
            if self.doc.root_of(s) == r {
                return Some(s);
            }
            s = self.doc.assigned_slot(s)?;
        }
        None
    }

    /// Anfitrion del arbol de sombra del nodo, si esta en el arbol de las reglas.
    fn part_host(&self, node: NodeId) -> Option<NodeId> {
        let r = self.doc.containing_shadow_root(node)?;
        let h = self.doc.shadow_host(r)?;
        let scope_root = self.shadow.get().unwrap_or_else(|| self.doc.root());
        (self.doc.root_of(h) == scope_root).then_some(h)
    }

    /// El nodo es el anfitrion del arbol de las reglas: solo cumple `:host` y `:host-context()`.
    fn featureless(&self, node: NodeId) -> bool {
        self.shadow.get().is_some_and(|r| self.doc.shadow_host(r) == Some(node))
    }

    /// Compara con las reglas del arbol exterior (los argumentos de `:host()`).
    fn outside<T>(&self, f: impl FnOnce() -> T) -> T {
        let saved = self.shadow.replace(None);
        let r = f();
        self.shadow.set(saved);
        r
    }

    fn prev_element(&self, node: NodeId) -> Option<NodeId> {
        let mut n = self.doc.get(node)?.prev_sibling();
        while let Some(id) = n {
            if self.element(id).is_some() {
                return Some(id);
            }
            n = self.doc.get(id)?.prev_sibling();
        }
        None
    }

    fn next_element(&self, node: NodeId) -> Option<NodeId> {
        let mut n = self.doc.get(node)?.next_sibling();
        while let Some(id) = n {
            if self.element(id).is_some() {
                return Some(id);
            }
            n = self.doc.get(id)?.next_sibling();
        }
        None
    }

    /// Posiciones del elemento entre sus hermanos; se calculan para todos ellos a la vez.
    fn nth_info(&self, node: NodeId) -> [u32; 4] {
        if let Some(v) = self.nth.borrow().get(&node) {
            return *v;
        }
        let Some(parent) = self.doc.get(node).and_then(|n| n.parent()) else {
            return [1, 1, 1, 1];
        };
        let mut cache = self.nth.borrow_mut();
        if cache.len() > MAX_CACHE_ENTRIES * 64 {
            cache.clear();
        }
        let mut by_type: FastMap<(Atom, Namespace), u32> = FastMap::default();
        let mut order = Vec::new();
        for c in self.doc.children(parent) {
            let Some(e) = self.element(c) else { continue };
            let t = by_type.entry((e.name, e.namespace)).or_insert(0);
            *t += 1;
            order.push((c, (e.name, e.namespace), *t));
        }
        let total = order.len() as u32;
        for (i, (c, key, t)) in order.into_iter().enumerate() {
            let i = i as u32;
            let of_type = by_type.get(&key).copied().unwrap_or(t);
            cache.insert(c, [i + 1, total - i, t, of_type - t + 1]);
        }
        cache.get(&node).copied().unwrap_or([1, 1, 1, 1])
    }

    /// Indica si el elemento cumple alguno de los selectores de la lista.
    pub fn matches_list(&self, list: &SelectorList, node: NodeId) -> bool {
        list.0.iter().any(|s| s.pseudo_element.is_none() && self.matches(s, node))
    }

    /// Compara un selector complejo, sin tener en cuenta su pseudoelemento.
    pub fn matches(&self, sel: &Selector, node: NodeId) -> bool {
        self.steps.set(0);
        self.matches_inner(sel, node, 0)
    }

    /// Como [`Self::matches`] con `:scope` (y `&`) puesto en `root`, o sin cambiarlo.
    pub fn matches_scoped(&self, sel: &Selector, node: NodeId, root: Option<NodeId>) -> bool {
        let saved = self.scoped.replace(root);
        let matched = self.matches(sel, node);
        self.scoped.set(saved);
        matched
    }

    fn matches_inner(&self, sel: &Selector, node: NodeId, depth: u16) -> bool {
        let c = &sel.compounds;
        let Some(e) = self.element(node) else { return false };
        if !self.compound(&c[0], node, e, depth) {
            return false;
        }
        if c.len() == 1 {
            return true;
        }
        let first = |from: NodeId, comb: Combinator| match comb {
            Combinator::Descendant | Combinator::Child => self.parent_element(from),
            Combinator::NextSibling => {
                self.note_siblings(from, SIB_ADJACENT);
                self.prev_element(from)
            }
            Combinator::LaterSibling => {
                self.note_siblings(from, SIB_ADJACENT);
                self.prev_element(from)
            }
            Combinator::Slot => self.slot_in_scope(from),
            Combinator::Part => self.part_host(from),
        };
        // Cada entrada es un candidato para el compuesto `i`. Como mucho hay una alternativa
        // pendiente por compuesto, asi que la pila nunca supera su numero.
        let mut stack: Vec<(usize, Option<NodeId>)> = vec![(1, first(node, c[0].combinator))];
        while let Some((i, candidate)) = stack.pop() {
            let Some(n) = candidate else { continue };
            if !self.step() {
                return false;
            }
            let comb = c[i - 1].combinator;
            let matched = self.element(n).is_some_and(|e| self.compound(&c[i], n, e, depth));
            if matched && i + 1 == c.len() {
                return true;
            }
            // Otro candidato para este compuesto solo puede servir si este no coincide o
            // si lo que queda depende de cual se elija. Tras un descendiente seguido de
            // otro descendiente, o un hermano posterior seguido de algo que no sea el
            // hermano inmediato, un candidato mas lejano nunca encuentra nada nuevo.
            let next = c[i].combinator;
            let retry = match comb {
                Combinator::Descendant => !matched || next != Combinator::Descendant,
                Combinator::LaterSibling => !matched || next == Combinator::NextSibling,
                Combinator::Child | Combinator::NextSibling | Combinator::Slot | Combinator::Part => false,
            };
            if retry {
                stack.push((i, first(n, comb)));
            }
            if matched {
                stack.push((i + 1, first(n, next)));
            }
        }
        false
    }

    fn any(&self, list: &SelectorList, node: NodeId, depth: u16) -> bool {
        if depth >= MAX_SELECTOR_DEPTH {
            return false;
        }
        // Dentro de otro selector, un pseudoelemento nunca coincide. Cada alternativa cuenta
        // como un paso: una lista enorme no puede salir gratis.
        list.0.iter().any(|s| s.pseudo_element.is_none() && self.step() && self.matches_inner(s, node, depth + 1))
    }

    fn compound(&self, c: &Compound, node: NodeId, e: &Element, depth: u16) -> bool {
        if self.shadow.get().is_some()
            && self.featureless(node)
            && !c.parts.iter().any(|s| matches!(s, Simple::Host(_) | Simple::HostContext(_)))
            && !(self.scoped.get() == Some(node) && c.parts.iter().all(names_scope))
        {
            return false;
        }
        c.parts.iter().all(|s| self.simple(s, node, e, depth))
    }

    fn name_eq(&self, a: &str, b: &str) -> bool {
        if self.quirks { a.eq_ignore_ascii_case(b) } else { a == b }
    }

    fn simple(&self, s: &Simple, node: NodeId, e: &Element, depth: u16) -> bool {
        let html = e.namespace == Namespace::Html;
        match s {
            Simple::Universal => true,
            Simple::Host(arg) => self.featureless(node) && arg.as_ref().is_none_or(|l| self.outside(|| self.any(l, node, depth))),
            Simple::HostContext(l) => {
                if !self.featureless(node) {
                    return false;
                }
                self.outside(|| {
                    let mut cur = Some(node);
                    let mut n = 0;
                    while let Some(c) = cur {
                        n += 1;
                        if n > MAX_SELECTOR_DEPTH as usize * 64 || !self.step() {
                            return false;
                        }
                        if self.element(c).is_some() && self.any(l, c, depth) {
                            return true;
                        }
                        cur = self.doc.shadow_including_parent(c);
                    }
                    false
                })
            }
            Simple::Part(names) => {
                let parts = Names::attr(e, Atom::new("part")).unwrap_or("");
                names.iter().all(|n| parts.split_ascii_whitespace().any(|p| p == &**n))
            }
            Simple::Type { name, name_lower } => e.name == if html { *name_lower } else { *name },
            Simple::Namespace(ns) => *ns == Some(e.namespace),
            Simple::DefaultNamespace(ns) => *ns == e.namespace,
            Simple::Id(id) => self.names.id_of(e).is_some_and(|v| self.name_eq(v, id)),
            Simple::Class(c) => self.names.classes_of(e).any(|v| self.name_eq(v, c)),
            Simple::Attr(a) => self.attribute(a, e, html),
            Simple::Pseudo(p) => self.pseudo(*p, node, e),
            Simple::Lang(langs) => {
                let lang = self.inherited_attr(node, "lang").unwrap_or_default().to_ascii_lowercase();
                langs.iter().any(|want| {
                    let want = want.trim_end_matches("-*");
                    want == "*" && !lang.is_empty() || lang.strip_prefix(want).is_some_and(|r| r.is_empty() || r.starts_with('-'))
                })
            }
            Simple::Dir(rtl) => {
                let dir = self.inherited_attr(node, "dir").unwrap_or_default();
                dir.eq_ignore_ascii_case("rtl") == *rtl
            }
            Simple::Is(l) | Simple::Where(l) | Simple::Parent(Some(l)) => self.any(l, node, depth),
            Simple::Not(l) => !self.any(l, node, depth),
            Simple::Parent(None) | Simple::Scoped => self.is_scope(node),
            Simple::Has(rel) => depth < MAX_SELECTOR_DEPTH && rel.iter().any(|r| self.has(r, node, depth + 1)),
            Simple::Nth(n) => self.nth(n, node, depth),
            Simple::HasAnchor => self.has_anchor.get() == Some(node),
        }
    }

    fn is_scope(&self, node: NodeId) -> bool {
        match self.scoped.get().or(self.scope) {
            Some(s) => s == node,
            None => self.doc.document_element() == Some(node),
        }
    }

    /// Valor del atributo en el elemento o en su ancestro mas cercano que lo tenga.
    fn inherited_attr(&self, node: NodeId, name: &str) -> Option<&'a str> {
        let mut n = Some(node);
        while let Some(id) = n {
            if let Some(v) = self.element(id).and_then(|e| e.attr(name)) {
                return Some(v);
            }
            n = self.doc.get(id)?.parent();
        }
        None
    }

    fn attribute(&self, a: &AttrSelector, e: &Element, html: bool) -> bool {
        let name = if html { a.name_lower } else { a.name };
        let Some(attr) = e.attributes.iter().find(|x| x.namespace.is_none() && x.name == name) else {
            return false;
        };
        let (v, want) = (&*attr.value, &*a.value);
        let ignore = a.ignore_case.unwrap_or_else(|| html && is_case_insensitive_attr(&a.name_lower.as_str()));
        let eq = |x: &str, y: &str| if ignore { x.eq_ignore_ascii_case(y) } else { x == y };
        let sub = |x: &str, y: &str| {
            if ignore { x.to_ascii_lowercase().contains(&y.to_ascii_lowercase()) } else { x.contains(y) }
        };
        match a.op {
            AttrOp::Exists => true,
            AttrOp::Equals => eq(v, want),
            AttrOp::Includes => !want.is_empty() && v.split_ascii_whitespace().any(|w| eq(w, want)),
            AttrOp::DashMatch => {
                eq(v, want) || v.len() > want.len() && v.is_char_boundary(want.len()) && eq(&v[..want.len()], want) && v.as_bytes()[want.len()] == b'-'
            }
            AttrOp::Prefix => !want.is_empty() && v.len() >= want.len() && v.is_char_boundary(want.len()) && eq(&v[..want.len()], want),
            AttrOp::Suffix => {
                let at = v.len().wrapping_sub(want.len());
                !want.is_empty() && v.len() >= want.len() && v.is_char_boundary(at) && eq(&v[at..], want)
            }
            AttrOp::Substring => !want.is_empty() && sub(v, want),
        }
    }

    fn nth(&self, n: &Nth, node: NodeId, depth: u16) -> bool {
        self.note_siblings(
            node,
            match n.kind {
                NthKind::Child | NthKind::OfType => SIB_FORWARD,
                NthKind::LastChild | NthKind::LastOfType => SIB_BACKWARD,
            },
        );
        let index = match &n.of {
            None => {
                let info = self.nth_info(node);
                info[match n.kind {
                    NthKind::Child => 0,
                    NthKind::LastChild => 1,
                    NthKind::OfType => 2,
                    NthKind::LastOfType => 3,
                }] as i64
            }
            Some(list) => {
                if !self.any(list, node, depth) {
                    return false;
                }
                let forward = n.kind == NthKind::Child;
                let mut count = 1i64;
                let mut cur = node;
                loop {
                    let next = if forward { self.prev_element(cur) } else { self.next_element(cur) };
                    let Some(s) = next else { break };
                    if !self.step() {
                        return false;
                    }
                    count += i64::from(self.any(list, s, depth));
                    cur = s;
                }
                count
            }
        };
        let (a, b) = (i64::from(n.a), i64::from(n.b));
        // Existe k >= 0 con a*k + b = indice.
        let d = index - b;
        if a == 0 { d == 0 } else { d % a == 0 && d / a >= 0 }
    }

    /// `:has()`: busca entre los candidatos alguno que cumpla el selector relativo.
    fn has(&self, rel: &RelativeSelector, anchor: NodeId, depth: u16) -> bool {
        let key = (std::ptr::from_ref(rel) as usize, anchor, self.scoped.get().or(self.scope), self.shadow.get());
        if let Some(&r) = self.has_cache.borrow().get(&key) {
            return r;
        }
        let saved = self.has_anchor.replace(Some(anchor));
        // Agotado el presupuesto hay que dejar de recorrer candidatos, no solo de compararlos.
        let exhausted = Cell::new(false);
        let test = |n: NodeId| {
            if !self.step() {
                exhausted.set(true);
            }
            exhausted.get() || self.matches_inner(&rel.selector, n, depth)
        };
        // Con un solo compuesto basta mirar los candidatos directos.
        let shallow = rel.selector.compounds.len() == 2;
        let found = match rel.combinator {
            Combinator::Child if shallow => self.doc.children(anchor).any(test),
            Combinator::Descendant | Combinator::Child => self.doc.descendants(anchor).any(test),
            Combinator::NextSibling if shallow => self.next_element(anchor).is_some_and(test),
            Combinator::Slot | Combinator::Part => false,
            Combinator::NextSibling | Combinator::LaterSibling => {
                let mut found = false;
                let mut cur = self.next_element(anchor);
                while let Some(s) = cur {
                    if test(s) || (!shallow && self.doc.descendants(s).any(test)) {
                        found = true;
                        break;
                    }
                    cur = self.next_element(s);
                }
                found
            }
        } && !exhausted.get();
        self.has_anchor.set(saved);
        // Lo que se corto por el presupuesto no se guarda.
        let mut cache = self.has_cache.borrow_mut();
        if !exhausted.get() && cache.len() < MAX_HAS_CACHE {
            cache.insert(key, found);
        }
        found
    }

    /// El control esta deshabilitado por su atributo o por un `<fieldset disabled>`.
    fn is_disabled(&self, node: NodeId, e: &Element) -> bool {
        let name = e.name.as_str();
        let own = matches!(&*name, "button" | "input" | "select" | "textarea" | "optgroup" | "option" | "fieldset");
        if !own || e.namespace != Namespace::Html {
            return false;
        }
        if e.attr("disabled").is_some() {
            return true;
        }
        if &*name == "option" {
            return self.parent_element(node).and_then(|p| self.element(p)).is_some_and(|p| p.is_html("optgroup") && p.attr("disabled").is_some());
        }
        if &*name == "optgroup" {
            return false;
        }
        // Un fieldset deshabilitado afecta a sus descendientes salvo los de su primer legend.
        let mut child = node;
        let mut cur = self.parent_element(node);
        while let Some(p) = cur {
            let Some(pe) = self.element(p) else { break };
            if pe.is_html("fieldset") && pe.attr("disabled").is_some() {
                let first_legend = self.doc.children(p).find(|c| self.element(*c).is_some_and(|c| c.is_html("legend")));
                if first_legend != Some(child) {
                    return true;
                }
            }
            child = p;
            cur = self.parent_element(p);
        }
        false
    }

    fn is_editable(&self, node: NodeId, e: &Element) -> bool {
        let name = e.name.as_str();
        if e.namespace == Namespace::Html && matches!(&*name, "input" | "textarea") {
            let text_like = &*name == "textarea"
                || !matches!(
                    e.attr("type").unwrap_or("text").to_ascii_lowercase().as_str(),
                    "hidden" | "checkbox" | "radio" | "file" | "submit" | "image" | "reset" | "button" | "range" | "color"
                );
            return text_like && e.attr("readonly").is_none() && !self.is_disabled(node, e);
        }
        match self.inherited_attr(node, "contenteditable") {
            Some(v) => !v.eq_ignore_ascii_case("false"),
            None => self.doc.design_mode,
        }
    }

    fn pseudo(&self, p: PseudoClass, node: NodeId, e: &Element) -> bool {
        use PseudoClass as P;
        let flags = || self.state.state(node);
        let has = |f: StateFlags| flags().contains(f);
        let html = |names: &[&str]| e.namespace == Namespace::Html && names.contains(&&*e.name.as_str());
        let input_type = || e.attr("type").unwrap_or("text").to_ascii_lowercase();
        let checkable = || html(&["input"]) && matches!(input_type().as_str(), "checkbox" | "radio");
        let form_control = || html(&["input", "select", "textarea", "button", "fieldset", "form", "output"]);
        match p {
            P::Hover => has(StateFlags::HOVER),
            P::Active => has(StateFlags::ACTIVE),
            P::Focus => has(StateFlags::FOCUS),
            P::FocusVisible => has(StateFlags::FOCUS_VISIBLE),
            P::FocusWithin => has(StateFlags::FOCUS_WITHIN),
            P::Target => has(StateFlags::TARGET),
            P::AnyLink => self.names.is_link(e),
            P::Link | P::Visited => {
                let visited = self.visited == VisitedMode::Revealed && has(StateFlags::VISITED);
                self.names.is_link(e) && visited == (p == P::Visited)
            }
            P::Checked => {
                let f = flags();
                if f.contains(StateFlags::CHECKED_DIRTY) {
                    return f.contains(StateFlags::CHECKED);
                }
                (checkable() && e.attr("checked").is_some()) || (html(&["option"]) && e.attr("selected").is_some())
            }
            P::Indeterminate => has(StateFlags::INDETERMINATE) || (html(&["progress"]) && e.attr("value").is_none()),
            P::Disabled => self.is_disabled(node, e),
            P::Enabled => html(&["button", "input", "select", "textarea", "optgroup", "option", "fieldset"]) && !self.is_disabled(node, e),
            P::Required => html(&["input", "select", "textarea"]) && e.attr("required").is_some(),
            P::Optional => html(&["input", "select", "textarea"]) && e.attr("required").is_none(),
            P::ReadWrite => self.is_editable(node, e),
            P::ReadOnly => !self.is_editable(node, e),
            P::PlaceholderShown => {
                let f = flags();
                let empty = if f.contains(StateFlags::VALUE_DIRTY) { !f.contains(StateFlags::HAS_VALUE) } else { e.attr("value").is_none_or(str::is_empty) };
                html(&["input", "textarea"]) && e.attr("placeholder").is_some() && empty
            }
            P::Default => (checkable() && e.attr("checked").is_some()) || (html(&["option"]) && e.attr("selected").is_some()),
            P::Invalid => form_control() && has(StateFlags::INVALID),
            P::Valid => form_control() && !has(StateFlags::INVALID),
            P::UserInvalid => form_control() && has(StateFlags::INVALID) && has(StateFlags::USER_INTERACTED),
            P::UserValid => form_control() && !has(StateFlags::INVALID) && has(StateFlags::USER_INTERACTED),
            P::InRange | P::OutOfRange => {
                let ranged = html(&["input"]) && (e.attr("min").is_some() || e.attr("max").is_some());
                ranged && has(StateFlags::OUT_OF_RANGE) == (p == P::OutOfRange)
            }
            P::Root => self.doc.document_element() == Some(node),
            P::Scope => self.is_scope(node),
            P::Empty => !self.doc.children(node).any(|c| match self.doc.get(c).map(|n| &n.data) {
                Some(rsm_dom::NodeData::Element(_)) => true,
                Some(rsm_dom::NodeData::Text(t)) => !t.is_empty(),
                _ => false,
            }),
            P::FirstChild => {
                self.note_siblings(node, SIB_FORWARD);
                self.prev_element(node).is_none()
            }
            P::LastChild => {
                self.note_siblings(node, SIB_BACKWARD);
                self.next_element(node).is_none()
            }
            P::OnlyChild => {
                self.note_siblings(node, SIB_FORWARD | SIB_BACKWARD);
                self.prev_element(node).is_none() && self.next_element(node).is_none()
            }
            P::FirstOfType => {
                self.note_siblings(node, SIB_FORWARD);
                self.nth_info(node)[2] == 1
            }
            P::LastOfType => {
                self.note_siblings(node, SIB_BACKWARD);
                self.nth_info(node)[3] == 1
            }
            P::OnlyOfType => {
                self.note_siblings(node, SIB_FORWARD | SIB_BACKWARD);
                let i = self.nth_info(node);
                i[2] == 1 && i[3] == 1
            }
            P::Defined => !has(StateFlags::UNDEFINED),
            P::Fullscreen => has(StateFlags::FULLSCREEN),
            P::PictureInPicture => has(StateFlags::PICTURE_IN_PICTURE),
            P::Modal => has(StateFlags::MODAL),
            P::PopoverOpen => has(StateFlags::POPOVER_OPEN),
            P::Open => html(&["details", "dialog"]) && e.attr("open").is_some(),
            P::Autofill => has(StateFlags::AUTOFILL),
            P::Playing => html(&["audio", "video"]) && has(StateFlags::PLAYING),
            P::Paused => html(&["audio", "video"]) && !has(StateFlags::PLAYING),
            // De los trozos de un subtitulo: ningun elemento.
            P::Past | P::Future => false,
        }
    }
}

/// Si lo pide la raiz del alcance: en un arbol de sombra puede ser el anfitrion.
fn names_scope(s: &Simple) -> bool {
    match s {
        Simple::Scoped | Simple::Parent(_) | Simple::Pseudo(PseudoClass::Scope) => true,
        // Basta una alternativa que la nombre: las demas no valen para el anfitrion.
        Simple::Is(l) | Simple::Where(l) => l.0.iter().any(|x| matches!(&x.compounds[..], [c] if c.parts.iter().all(names_scope))),
        _ => false,
    }
}

/// `Element.matches()`.
pub fn matches(doc: &Document, state: &dyn ElementState, node: NodeId, list: &SelectorList) -> bool {
    let mut cx = MatchContext::new(doc, state);
    cx.scope = Some(node);
    cx.matches_list(list, node)
}

/// `Element.closest()`.
pub fn closest(doc: &Document, state: &dyn ElementState, node: NodeId, list: &SelectorList) -> Option<NodeId> {
    let mut cx = MatchContext::new(doc, state);
    cx.scope = Some(node);
    std::iter::once(node).chain(doc.ancestors(node)).find(|n| cx.matches_list(list, *n))
}

/// El `:scope` de una consulta sobre `root`: desde el documento, su elemento raiz.
fn scoping_element(doc: &Document, root: NodeId) -> Option<NodeId> {
    Some(root).filter(|r| *r != doc.root())
}

/// El selector de una lista de uno solo sin pseudoelemento.
fn single(list: &SelectorList) -> Option<&Selector> {
    match &list.0[..] {
        [s] if s.pseudo_element.is_none() => Some(s),
        _ => None,
    }
}

/// Las partes de un selector de un solo compuesto de tipos y clases, que solo miran al elemento.
fn tags_and_classes(sel: &Selector) -> Option<&[Simple]> {
    match &sel.compounds[..] {
        [c] if c.parts.iter().all(|p| matches!(p, Simple::Type { .. } | Simple::Class(_))) => Some(&c.parts),
        _ => None,
    }
}

impl MatchContext<'_> {
    /// Si el sujeto de `sel` pide un `id`, lo que responde el indice del documento sin recorrer
    /// el arbol: `Some` es el resultado; `None`, que hay que recorrerlo (el primero con ese `id`
    /// no sirve y puede haber otros).
    fn first_by_id(&self, sel: &Selector, root: NodeId) -> Option<Option<NodeId>> {
        if self.quirks {
            return None;
        }
        let id = sel.compounds[0].parts.iter().find_map(|p| match p {
            Simple::Id(id) => Some(id),
            _ => None,
        })?;
        let top = self.doc.ancestors(root).last().unwrap_or(root);
        let Some(first) = self.doc.element_by_id_in(top, id) else { return Some(None) };
        let inside = self.doc.ancestors(first).any(|a| a == root);
        (inside && self.matches(sel, first)).then_some(Some(first))
    }

    /// El elemento cumple todas las partes (de [`tags_and_classes`]).
    fn all_parts(&self, parts: &[Simple], node: NodeId, e: &Element) -> bool {
        parts.iter().all(|p| self.simple(p, node, e, 0))
    }

    /// Los elementos bajo `root` que pueden casar con `sel`: los que no tienen alguna clase que
    /// pide su sujeto se descartan con la mascara, sin mirar sus atributos.
    fn candidates<'d>(&self, doc: &'d Document, root: NodeId, sel: &Selector) -> impl Iterator<Item = (NodeId, &'d Element)> {
        let wanted = sel.compounds[0].parts.iter().fold(0, |m, p| match p {
            Simple::Class(c) => m | class_bit(c),
            _ => m,
        });
        doc.descendant_elements(root).filter(move |(_, e)| wanted == 0 || doc.may_have_classes(e, wanted))
    }
}

/// `querySelector()` sobre los descendientes de `root`.
pub fn query_selector(doc: &Document, state: &dyn ElementState, root: NodeId, list: &SelectorList) -> Option<NodeId> {
    let mut cx = MatchContext::new(doc, state);
    cx.scope = scoping_element(doc, root);
    if let Some(sel) = single(list) {
        if let Some(found) = cx.first_by_id(sel, root) {
            return found;
        }
        let mut candidates = cx.candidates(doc, root, sel);
        return match tags_and_classes(sel) {
            Some(parts) => candidates.find(|&(n, e)| cx.all_parts(parts, n, e)).map(|(n, _)| n),
            None => candidates.map(|(n, _)| n).find(|n| cx.matches_list(list, *n)),
        };
    }
    let mut elements = doc.descendant_elements(root).map(|(n, _)| n);
    match Prefilter::new(list) {
        Some(p) => elements.find(|n| p.matches(&cx, list, *n)),
        None => elements.find(|n| cx.matches_list(list, *n)),
    }
}

/// `querySelectorAll()` sobre los descendientes de `root`, en orden de documento.
pub fn query_selector_all(doc: &Document, state: &dyn ElementState, root: NodeId, list: &SelectorList) -> Vec<NodeId> {
    let mut cx = MatchContext::new(doc, state);
    cx.scope = scoping_element(doc, root);
    if let Some(sel) = single(list) {
        let candidates = cx.candidates(doc, root, sel);
        return match tags_and_classes(sel) {
            Some(parts) => candidates.filter(|&(n, e)| cx.all_parts(parts, n, e)).map(|(n, _)| n).collect(),
            None => candidates.map(|(n, _)| n).filter(|n| cx.matches_list(list, *n)).collect(),
        };
    }
    let elements = doc.descendant_elements(root).map(|(n, _)| n);
    match Prefilter::new(list) {
        Some(p) => elements.filter(|n| p.matches(&cx, list, *n)).collect(),
        None => elements.filter(|n| cx.matches_list(list, *n)).collect(),
    }
}

/// Selectores en una lista a partir de los cuales compensa mirar antes las claves del elemento.
const PREFILTER_MIN_SELECTORS: usize = 4;

/// Para una lista larga (hay paginas que buscan decenas de clases a la vez en cada raiz de
/// sombra): de cada selector, las claves que puede exigir su compuesto sujeto, las de
/// [`Selector::buckets`], como bits. Las del elemento se calculan una vez y descartan casi todos
/// los selectores sin compararlos; una coincidencia de bits no decide nada, solo obliga a mirar.
struct Prefilter {
    masks: Vec<u64>,
    ids: bool,
    classes: bool,
    attrs: bool,
}

fn key_bit(b: Bucket) -> u64 {
    let (kind, hash) = match b {
        Bucket::Id(h) => (1, h),
        Bucket::Class(h) => (2, h),
        Bucket::Tag(h) => (3, h),
        Bucket::Attr(h) => (4, h),
        Bucket::Universal => return u64::MAX,
    };
    1 << ((hash ^ u32::wrapping_mul(kind, 0x9e37_79b9)).wrapping_mul(0x0100_0193) >> 26)
}

impl Prefilter {
    fn new(list: &SelectorList) -> Option<Self> {
        if list.0.len() < PREFILTER_MIN_SELECTORS {
            return None;
        }
        let mut p = Self { masks: Vec::with_capacity(list.0.len()), ids: false, classes: false, attrs: false };
        let mut keys = Vec::new();
        for s in list.0.iter() {
            keys.clear();
            s.buckets(&mut keys, &|_| 0);
            let mut mask = 0;
            for &k in &keys {
                p.ids |= matches!(k, Bucket::Id(_));
                p.classes |= matches!(k, Bucket::Class(_));
                p.attrs |= matches!(k, Bucket::Attr(_));
                mask |= key_bit(k);
            }
            p.masks.push(mask);
        }
        Some(p)
    }

    fn matches(&self, cx: &MatchContext, list: &SelectorList, node: NodeId) -> bool {
        let Some(e) = cx.element(node) else { return false };
        let mut have = key_bit(Bucket::Tag(name_hash(&e.name.as_str())));
        if self.ids
            && let Some(id) = cx.names.id_of(e)
        {
            have |= key_bit(Bucket::Id(name_hash(id)));
        }
        if self.classes {
            for c in cx.names.classes_of(e) {
                have |= key_bit(Bucket::Class(name_hash(c)));
            }
        }
        if self.attrs {
            for a in &e.attributes {
                have |= key_bit(Bucket::Attr(name_hash(&a.name.as_str())));
            }
        }
        list.0.iter().zip(&self.masks).any(|(s, &mask)| mask & have != 0 && s.pseudo_element.is_none() && cx.matches(s, node))
    }
}
