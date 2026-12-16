//! Indice de reglas activas: por id, clase y etiqueta, con capas, dependencias para la
//! invalidacion y filtro de ancestros.

use crate::declaration::DeclarationBlock;
use crate::device::Device;
use crate::limits::MAX_IMPORT_DEPTH;
use crate::matching::{Names, StateFlags};
use crate::media::ContainerCondition;
use crate::selector::*;
use crate::stylesheet::{CssRule, FontFaceRule, KeyframesRule, StyleSheet};
use crate::util::{FastMap, name_hash};
use rsm_dom::Element;
use std::collections::HashMap;
use std::rc::Rc;

#[derive(Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Debug, Hash)]
pub enum Origin {
    UserAgent,
    User,
    Author,
}

/// Rango de capa de las reglas que no estan en ninguna.
pub(crate) const UNLAYERED: u32 = u32::MAX;

pub(crate) struct Rule {
    pub list: SelectorList,
    /// Indice del selector dentro de `list`.
    pub index: u32,
    pub block: Rc<DeclarationBlock>,
    pub specificity: u32,
    pub origin: Origin,
    /// Posicion de su capa; mayor gana entre declaraciones normales.
    pub layer: u32,
    pub order: u32,
    pub pseudo: Option<PseudoElement>,
    pub hashes: [u32; 4],
    /// Indice en `Stylist::containers`; 0 si no depende de ningun contenedor.
    pub container: u32,
    pub has_normal: bool,
    pub has_important: bool,
}

impl Rule {
    pub fn selector(&self) -> &Selector {
        &self.list.0[self.index as usize]
    }
}

pub(crate) const DEP_SELF: u8 = 1;
/// Afecta a los descendientes del elemento que cambia.
pub(crate) const DEP_SUBTREE: u8 = 2;
/// Afecta a los hermanos posteriores y a sus descendientes.
pub(crate) const DEP_SIBLINGS: u8 = 4;
/// Aparece dentro de `:has()`: puede afectar a cualquier ancestro o hermano.
pub(crate) const DEP_HAS: u8 = 8;
/// Afecta a todos los hermanos, tambien los anteriores (`:nth-last-child(... of S)`).
pub(crate) const DEP_ALL_SIBLINGS: u8 = 16;

/// De que nombres y estados dependen los selectores, y a quien afecta cada cambio.
#[derive(Default)]
pub(crate) struct Deps {
    names: FastMap<u32, u8>,
    states: [u32; 5],
    /// Hay selectores que dependen de los hermanos anteriores (`+`, `~`, `:nth-child`...).
    pub forward: bool,
    /// Hay selectores que dependen de los hermanos posteriores (`:last-child`...).
    pub backward: bool,
    /// Hay selectores con `:empty`.
    pub empty: bool,
    /// Alguna de esas dependencias alcanza tambien a los descendientes del hermano.
    pub sibling_subtree: bool,
    pub has: bool,
}

fn class_key(s: &str) -> u32 {
    name_hash(s)
}

fn id_key(s: &str) -> u32 {
    name_hash(s) ^ 0x9e37_79b9
}

fn attr_key(s: &str) -> u32 {
    name_hash(s).rotate_left(13) ^ 0x85eb_ca6b
}

impl Deps {
    pub fn class(&self, s: &str) -> u8 {
        self.names.get(&class_key(s)).copied().unwrap_or(0)
    }

    pub fn id(&self, s: &str) -> u8 {
        self.names.get(&id_key(s)).copied().unwrap_or(0)
    }

    pub fn attr(&self, s: &str) -> u8 {
        self.names.get(&attr_key(s)).copied().unwrap_or(0)
    }

    pub fn state(&self, changed: StateFlags) -> u8 {
        let mut flags = 0;
        for (i, mask) in self.states.iter().enumerate() {
            if mask & changed.0 != 0 {
                flags |= 1 << i;
            }
        }
        flags
    }

    fn add_name(&mut self, key: u32, scope: u8) {
        *self.names.entry(key).or_insert(0) |= scope;
    }

    fn add_state(&mut self, state: StateFlags, scope: u8) {
        for (i, mask) in self.states.iter_mut().enumerate() {
            if scope & (1 << i) != 0 {
                *mask |= state.0;
            }
        }
    }

    fn add_attrs(&mut self, names: &[&str], scope: u8) {
        for n in names {
            self.add_name(attr_key(n), scope);
        }
    }

    fn list(&mut self, list: &SelectorList, outer: u8) {
        for s in list.0.iter() {
            self.selector(s, outer);
        }
    }

    /// Registra las dependencias de un selector. `outer` es el alcance del elemento que
    /// debe cumplirlo respecto al sujeto de la regla.
    fn selector(&mut self, sel: &Selector, outer: u8) {
        let mut scope = outer;
        for (i, c) in sel.compounds.iter().enumerate() {
            if i > 0 {
                scope = match sel.compounds[i - 1].combinator {
                    Combinator::Descendant | Combinator::Child | Combinator::Slot | Combinator::Part => DEP_SUBTREE,
                    Combinator::NextSibling | Combinator::LaterSibling => {
                        self.forward = true;
                        // El compuesto de la derecha no es el sujeto: el cambio de un
                        // hermano llega a descendientes de otro.
                        self.sibling_subtree |= i > 1 || outer != DEP_SELF;
                        DEP_SIBLINGS
                    }
                };
                // Dentro de `:has()` o de `of S` se conserva tambien ese alcance.
                scope |= outer & (DEP_HAS | DEP_SIBLINGS | DEP_ALL_SIBLINGS);
            }
            for p in c.parts.iter() {
                self.simple(p, scope);
            }
        }
    }

    fn simple(&mut self, s: &Simple, scope: u8) {
        use PseudoClass as P;
        use StateFlags as F;
        match s {
            Simple::Id(i) => self.add_name(id_key(i), scope),
            Simple::Class(c) => self.add_name(class_key(c), scope),
            Simple::Attr(a) => self.add_name(attr_key(&a.name_lower.as_str()), scope),
            Simple::Lang(_) => self.add_attrs(&["lang"], scope | DEP_SUBTREE),
            Simple::Dir(_) => self.add_attrs(&["dir"], scope | DEP_SUBTREE),
            Simple::Is(l) | Simple::Where(l) | Simple::Not(l) | Simple::Parent(Some(l)) => {
                self.list(l, scope);
            }
            Simple::Host(Some(l)) => self.list(l, scope | DEP_SUBTREE),
            Simple::HostContext(l) => self.list(l, DEP_SUBTREE),
            Simple::Part(_) => self.add_attrs(&["part"], scope),
            Simple::Host(None) => {}
            Simple::Has(rel) => {
                self.has = true;
                for r in rel.iter() {
                    self.selector(&r.selector, DEP_HAS);
                }
            }
            Simple::Nth(n) => {
                self.sibling_subtree |= scope != DEP_SELF;
                match n.kind {
                    NthKind::Child | NthKind::OfType => self.forward = true,
                    NthKind::LastChild | NthKind::LastOfType => self.backward = true,
                }
                if let Some(of) = &n.of {
                    let siblings = match n.kind {
                        NthKind::LastChild => DEP_ALL_SIBLINGS,
                        _ => DEP_SIBLINGS,
                    };
                    self.list(of, scope | siblings);
                }
            }
            Simple::Pseudo(p) => match p {
                P::Hover => self.add_state(F::HOVER, scope),
                P::Active => self.add_state(F::ACTIVE, scope),
                P::Focus => self.add_state(F::FOCUS, scope),
                P::FocusVisible => self.add_state(F::FOCUS_VISIBLE, scope),
                P::FocusWithin => self.add_state(F::FOCUS_WITHIN, scope),
                P::Target => self.add_state(F::TARGET, scope),
                P::Link | P::Visited | P::AnyLink => {
                    self.add_state(F::VISITED, scope);
                    self.add_attrs(&["href"], scope);
                }
                P::Checked | P::Default => {
                    self.add_state(F::CHECKED | F::CHECKED_DIRTY, scope);
                    self.add_attrs(&["checked", "selected", "type"], scope);
                }
                P::Indeterminate => {
                    self.add_state(F::INDETERMINATE, scope);
                    self.add_attrs(&["value"], scope);
                }
                P::Disabled | P::Enabled => self.add_attrs(&["disabled"], scope | DEP_SUBTREE),
                P::Required | P::Optional => self.add_attrs(&["required"], scope),
                P::ReadOnly | P::ReadWrite => {
                    let scope = scope | DEP_SUBTREE;
                    self.add_attrs(&["readonly", "disabled", "contenteditable", "type"], scope);
                }
                P::PlaceholderShown => {
                    self.add_state(F::HAS_VALUE | F::VALUE_DIRTY, scope);
                    self.add_attrs(&["placeholder", "value"], scope);
                }
                P::Valid | P::Invalid | P::UserValid | P::UserInvalid => {
                    self.add_state(F::INVALID | F::USER_INTERACTED, scope);
                }
                P::InRange | P::OutOfRange => {
                    self.add_state(F::OUT_OF_RANGE, scope);
                    self.add_attrs(&["min", "max"], scope);
                }
                P::Defined => self.add_state(F::UNDEFINED, scope),
                P::Fullscreen => self.add_state(F::FULLSCREEN, scope),
                P::Modal => self.add_state(F::MODAL, scope),
                P::PopoverOpen => self.add_state(F::POPOVER_OPEN, scope),
                P::Autofill => self.add_state(F::AUTOFILL, scope),
                P::Playing | P::Paused => self.add_state(F::PLAYING, scope),
                P::Open => self.add_attrs(&["open"], scope),
                P::Empty => self.empty = true,
                P::FirstChild | P::FirstOfType => {
                    self.forward = true;
                    self.sibling_subtree |= scope != DEP_SELF;
                }
                P::LastChild | P::LastOfType => {
                    self.backward = true;
                    self.sibling_subtree |= scope != DEP_SELF;
                }
                P::OnlyChild | P::OnlyOfType => {
                    self.forward = true;
                    self.backward = true;
                    self.sibling_subtree |= scope != DEP_SELF;
                }
                P::Root | P::Scope => {}
            },
            Simple::Universal
            | Simple::Type { .. }
            | Simple::Namespace(_)
            | Simple::DefaultNamespace(_)
            | Simple::Parent(None)
            | Simple::HasAnchor => {}
        }
    }
}

/// Filtro de Bloom con contadores sobre los nombres (etiqueta, id y clases) de los ancestros
/// del elemento que se esta calculando.
pub(crate) struct AncestorFilter {
    counts: Box<[u32]>,
    names: Names,
}

const FILTER_BITS: u32 = 12;

impl Default for AncestorFilter {
    fn default() -> Self {
        Self { counts: vec![0; 1 << FILTER_BITS].into(), names: Names::get() }
    }
}

impl AncestorFilter {
    fn slots(h: u32) -> [usize; 2] {
        let mask = (1 << FILTER_BITS) - 1;
        [(h & mask) as usize, ((h >> FILTER_BITS) & mask) as usize]
    }

    pub fn clear(&mut self) {
        self.counts.fill(0);
    }

    pub fn push(&mut self, e: &Element) {
        element_hashes(e, self.names, |h| {
            for s in Self::slots(h) {
                self.counts[s] += 1;
            }
        });
    }

    pub fn pop(&mut self, e: &Element) {
        element_hashes(e, self.names, |h| {
            for s in Self::slots(h) {
                self.counts[s] = self.counts[s].saturating_sub(1);
            }
        });
    }

    /// `false` si con seguridad ningun ancestro tiene todos esos nombres.
    pub fn may_match(&self, hashes: &[u32; 4]) -> bool {
        hashes.iter().all(|h| *h == 0 || Self::slots(*h).iter().all(|s| self.counts[*s] > 0))
    }
}

fn element_hashes(e: &Element, names: Names, mut f: impl FnMut(u32)) {
    f(name_hash(&e.name.as_str()).max(1));
    if let Some(id) = names.id_of(e) {
        f(name_hash(id).max(1));
    }
    for c in names.classes_of(e) {
        f(name_hash(c).max(1));
    }
}

#[derive(Default)]
struct Layers {
    /// (padre, nombre) de cada capa, en orden de creacion.
    nodes: Vec<(Option<usize>, Box<str>)>,
    children: HashMap<(Option<usize>, Box<str>), usize>,
    anonymous: u32,
}

impl Layers {
    fn child(&mut self, parent: Option<usize>, name: Option<&str>) -> usize {
        let name: Box<str> = match name {
            Some(n) => n.into(),
            None => {
                // Un espacio no puede aparecer en un nombre de capa real.
                self.anonymous += 1;
                format!(" {}", self.anonymous).into()
            }
        };
        let next = self.nodes.len();
        *self.children.entry((parent, name.clone())).or_insert_with(|| {
            self.nodes.push((parent, name));
            next
        })
    }

    fn path(&mut self, mut parent: Option<usize>, path: &[Box<str>]) -> usize {
        for seg in path {
            parent = Some(self.child(parent, Some(seg)));
        }
        parent.unwrap_or(0)
    }

    /// Posicion final de cada capa: las hijas van antes que las reglas propias de su madre.
    fn ranks(&self) -> Vec<u32> {
        let n = self.nodes.len();
        let mut kids: Vec<Vec<usize>> = vec![Vec::new(); n];
        let mut roots = Vec::new();
        for (i, (parent, _)) in self.nodes.iter().enumerate() {
            match parent {
                Some(p) => kids[*p].push(i),
                None => roots.push(i),
            }
        }
        let mut ranks = vec![0; n];
        let mut next = 1;
        // Postorden con pila explicita: (capa, siguiente hija por visitar).
        let mut stack: Vec<(usize, usize)> = roots.into_iter().rev().map(|r| (r, 0)).collect();
        while let Some((node, i)) = stack.last_mut() {
            if let Some(&k) = kids[*node].get(*i) {
                *i += 1;
                stack.push((k, 0));
            } else {
                ranks[*node] = next;
                next += 1;
                stack.pop();
            }
        }
        ranks
    }
}

#[derive(Default)]
pub(crate) struct Stylist {
    pub rules: Vec<Rule>,
    by_id: FastMap<u32, Vec<u32>>,
    by_class: FastMap<u32, Vec<u32>>,
    by_tag: FastMap<u32, Vec<u32>>,
    by_attr: FastMap<u32, Vec<u32>>,
    universal: Vec<u32>,
    /// Cadenas de condiciones de contenedor; la 0 esta vacia.
    pub containers: Vec<Vec<Rc<ContainerCondition>>>,
    pub keyframes: HashMap<Rc<str>, Rc<KeyframesRule>>,
    pub font_faces: Vec<Rc<FontFaceRule>>,
    pub deps: Deps,
    /// Resultado de cada consulta de medios evaluada, en orden.
    pub media_results: Vec<bool>,
    /// Hay reglas para algun pseudoelemento.
    pub has_pseudo_rules: bool,
    /// Reglas cuyo sujeto es `:host`, `::slotted()` o `::part()`: no van en los indices.
    pub host_rules: Vec<u32>,
    pub slotted_rules: Vec<u32>,
    pub part_rules: Vec<u32>,
}

struct Walk<'a> {
    device: &'a Device,
    origin: Origin,
    layers: Layers,
    /// Capa (indice local) de cada regla anadida en este origen.
    rule_layers: Vec<(usize, Option<usize>)>,
}

impl Stylist {
    pub fn build(sheets: &[(Rc<StyleSheet>, Origin)], device: &Device) -> Self {
        let mut st = Self { containers: vec![Vec::new()], ..Self::default() };
        for origin in [Origin::UserAgent, Origin::User, Origin::Author] {
            let mut walk =
                Walk { device, origin, layers: Layers::default(), rule_layers: Vec::new() };
            for (sheet, _) in sheets.iter().filter(|s| s.1 == origin) {
                let active = !sheet.disabled && sheet.media.matches(device);
                st.media_results.push(active);
                if active {
                    st.walk(&sheet.rules, &mut walk, None, None, 0, 0);
                }
            }
            let ranks = walk.layers.ranks();
            for (rule, layer) in walk.rule_layers {
                st.rules[rule].layer = layer.map_or(UNLAYERED, |l| ranks[l]);
            }
        }
        for (i, rule) in st.rules.iter().enumerate() {
            let subject = &rule.selector().compounds[0];
            let special = if rule.selector().compounds.len() > 1 && subject.combinator == Combinator::Slot {
                Some(&mut st.slotted_rules)
            } else if rule.selector().compounds.len() > 1 && subject.combinator == Combinator::Part {
                Some(&mut st.part_rules)
            } else if subject.parts.iter().any(|p| matches!(p, Simple::Host(_) | Simple::HostContext(_))) {
                Some(&mut st.host_rules)
            } else {
                None
            };
            if let Some(list) = special {
                list.push(i as u32);
                continue;
            }
            let mut buckets = Vec::new();
            rule.selector().buckets(&mut buckets);
            for b in buckets {
                let list = match b {
                    Bucket::Id(h) => st.by_id.entry(h).or_default(),
                    Bucket::Class(h) => st.by_class.entry(h).or_default(),
                    Bucket::Tag(h) => st.by_tag.entry(h).or_default(),
                    Bucket::Attr(h) => st.by_attr.entry(h).or_default(),
                    Bucket::Universal => &mut st.universal,
                };
                if list.last() != Some(&(i as u32)) {
                    list.push(i as u32);
                }
            }
        }
        st
    }

    fn add(
        &mut self,
        walk: &mut Walk,
        list: &SelectorList,
        block: &Rc<DeclarationBlock>,
        layer: Option<usize>,
        container: u32,
    ) {
        if block.is_empty() {
            return;
        }
        let has_important = block.declarations().iter().any(|d| d.important);
        let has_normal = block.declarations().iter().any(|d| !d.important);
        for (index, sel) in list.0.iter().enumerate() {
            // Un pseudoelemento desconocido nunca coincide.
            if sel.pseudo_element == Some(PseudoElement::Unknown) {
                continue;
            }
            self.deps.selector(sel, DEP_SELF);
            self.has_pseudo_rules |= sel.pseudo_element.is_some();
            walk.rule_layers.push((self.rules.len(), layer));
            self.rules.push(Rule {
                list: list.clone(),
                index: index as u32,
                block: block.clone(),
                specificity: sel.specificity,
                origin: walk.origin,
                layer: UNLAYERED,
                order: self.rules.len() as u32,
                pseudo: sel.pseudo_element,
                hashes: sel.ancestor_hashes(),
                container,
                has_normal,
                has_important,
            });
        }
    }

    // La profundidad esta acotada por la de las reglas y la de los `@import`.
    fn walk(
        &mut self,
        rules: &[CssRule],
        walk: &mut Walk,
        parent: Option<&SelectorList>,
        layer: Option<usize>,
        container: u32,
        import_depth: usize,
    ) {
        for rule in rules {
            match rule {
                CssRule::Style(s) => {
                    self.add(walk, &s.selectors, &s.block, layer, container);
                    self.walk(&s.rules, walk, Some(&s.selectors), layer, container, import_depth);
                }
                CssRule::NestedDeclarations(block) => {
                    if let Some(list) = parent {
                        self.add(walk, list, block, layer, container);
                    }
                }
                CssRule::Media { media, rules } => {
                    let on = media.matches(walk.device);
                    self.media_results.push(on);
                    if on {
                        self.walk(rules, walk, parent, layer, container, import_depth);
                    }
                }
                CssRule::Supports { enabled, rules, .. } => {
                    if *enabled {
                        self.walk(rules, walk, parent, layer, container, import_depth);
                    }
                }
                CssRule::Layer { name, rules } => {
                    let l = match name {
                        Some(path) => walk.layers.path(layer, path),
                        None => walk.layers.child(layer, None),
                    };
                    self.walk(rules, walk, parent, Some(l), container, import_depth);
                }
                CssRule::LayerStatement(names) => {
                    for n in names {
                        walk.layers.path(layer, n);
                    }
                }
                CssRule::Container { condition, rules } => {
                    let mut chain = self.containers[container as usize].clone();
                    chain.push(condition.clone());
                    self.containers.push(chain);
                    let c = (self.containers.len() - 1) as u32;
                    self.walk(rules, walk, parent, layer, c, import_depth);
                }
                CssRule::Import(imp) => {
                    let Some(sheet) = &imp.sheet else { continue };
                    let on = imp.supports != Some(false) && imp.media.matches(walk.device);
                    self.media_results.push(on);
                    if !on || import_depth >= MAX_IMPORT_DEPTH {
                        continue;
                    }
                    let l = match &imp.layer {
                        Some(Some(path)) => Some(walk.layers.path(layer, path)),
                        Some(None) => Some(walk.layers.child(layer, None)),
                        None => layer,
                    };
                    self.walk(&sheet.rules, walk, None, l, container, import_depth + 1);
                }
                CssRule::FontFace(f) => self.font_faces.push(f.clone()),
                CssRule::Keyframes(k) => {
                    self.keyframes.insert(k.name.clone(), k.clone());
                }
                CssRule::Namespace { .. } | CssRule::Page { .. } | CssRule::Unknown { .. } => {}
            }
        }
    }

    /// Indices, ordenados y sin repetir, de las reglas que podrian aplicarse al elemento.
    pub fn candidates(&self, e: &Element, names: Names, out: &mut Vec<u32>) {
        out.clear();
        let mut add = |list: Option<&Vec<u32>>| {
            if let Some(l) = list {
                out.extend_from_slice(l);
            }
        };
        add(Some(&self.universal));
        add(self.by_tag.get(&name_hash(&e.name.as_str())));
        if !self.by_id.is_empty()
            && let Some(id) = names.id_of(e)
        {
            add(self.by_id.get(&name_hash(id)));
        }
        if !self.by_class.is_empty() {
            for c in names.classes_of(e) {
                add(self.by_class.get(&name_hash(c)));
            }
        }
        if !self.by_attr.is_empty() {
            for a in &e.attributes {
                add(self.by_attr.get(&name_hash(&a.name.as_str())));
            }
        }
        out.sort_unstable();
        out.dedup();
    }
}
