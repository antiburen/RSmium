//! Indice de reglas activas: por id, clase y etiqueta, con capas, dependencias para la
//! invalidacion y filtro de ancestros.

use crate::declaration::{DeclId, DeclarationBlock};
use crate::device::Device;
use crate::limits::MAX_IMPORT_DEPTH;
use crate::matching::{Names, StateFlags};
use crate::media::ContainerCondition;
use crate::properties::LonghandId;
use crate::registered::Registration;
use crate::scope::ScopeDef;
use crate::selector::*;
use crate::stylesheet::{CssRule, FontFaceRule, KeyframesRule, StyleSheet};
use crate::util::{FastMap, name_hash};
use rsm_dom::{Document, Element, NodeId};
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
    /// El `@scope` que la contiene (ver `Stylist::scopes`); 0 si ninguno.
    pub scope: u32,
    /// El sujeto tiene que ser la propia raiz del alcance.
    pub at_root: bool,
    pub has_normal: bool,
    pub has_important: bool,
    /// Dentro de `@starting-style`: solo para el estilo de partida.
    pub starting: bool,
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
    /// Estados de los que depende cada alcance en cualquier elemento.
    states: [u32; 5],
    /// Estados de los que depende cada alcance solo en los elementos con ese nombre: el
    /// compuesto que pide el estado exige tambien una etiqueta, id, clase o atributo. Asi,
    /// `.menu:hover .x` no recalcula todo el documento cuando cambia el `:hover` de `<body>`.
    state_names: [FastMap<u32, u32>; 5],
    /// Nombre que exige el compuesto que se esta registrando.
    cur_key: Option<u32>,
    /// Hay selectores que dependen de los hermanos anteriores (`+`, `~`, `:nth-child`...).
    pub forward: bool,
    /// Hay selectores que dependen de los hermanos posteriores (`:last-child`...).
    pub backward: bool,
    /// Alguna de esas dependencias va mas alla del hermano contiguo (`~`, `:nth-child()`,
    /// `:first-of-type`, `+` encadenados...). Si no, insertar o quitar un nodo, o cambiarle una
    /// clase, solo afecta al elemento hermano de al lado.
    pub forward_far: bool,
    pub backward_far: bool,
    /// Hay selectores con `:empty`.
    pub empty: bool,
    /// Alguna de esas dependencias alcanza tambien a los descendientes del hermano.
    pub sibling_subtree: bool,
    /// Nombres que exigen los sujetos de esas reglas, para no recalcular el subarbol entero del
    /// hermano (`body:last-child .menu`); `sibling_any` si alguno no exige ninguno.
    pub sibling_targets: FastMap<u32, ()>,
    pub sibling_any: bool,
    pub has: bool,
    /// Algun argumento de `:has()` puede cambiar de resultado con cualquier nodo.
    has_any: bool,
    /// Hay `+` dentro de `:has()`: importa tambien a quien separa un nodo nuevo.
    has_adjacent: bool,
    /// Hay `:empty` dentro de `:has()`: el texto tambien puede cambiar su resultado.
    has_empty: bool,
    /// Algun compuesto de `:has()` solo pide estados, como `:has(:checked)`.
    has_stateful: bool,
    /// Para cada nombre que pide un compuesto del argumento de un `:has()`, los demas nombres que
    /// exige ese compuesto (`.precio[style]`: para `style`, `.precio`); `None` si alguno no
    /// exige otro. Cambiar ese nombre en un elemento sin ninguno de ellos no mueve el `:has()`.
    has_gate: FastMap<u32, Option<FastMap<u32, ()>>>,
    /// Nombres (etiqueta, id, clase o atributo) sin los que ningun otro compuesto de `:has()`
    /// puede cumplirse.
    has_keys: FastMap<u32, ()>,
    /// Nombres de los compuestos que llevan un `:has()`, mire a donde mire, y si alguno no
    /// exige ninguno: quien puede ser el ancla de un `:has()`.
    has_subject_keys: FastMap<u32, ()>,
    has_subject_any: bool,
    /// Algun `:has()` mira a hermanos (`+`, `~`): el ancla puede ser un hermano anterior.
    has_siblings: bool,
    /// Algun `:has()` no esta en el sujeto: su resultado afecta tambien a los descendientes.
    has_subtree: bool,
    /// Nombres que exigen los sujetos de esos selectores (`.abierto:has(.x) .menu`: `.menu`), y
    /// si alguno no exige ninguno: a quien del subarbol del ancla puede afectar.
    has_subtree_keys: FastMap<u32, ()>,
    /// Si el sujeto no exige nombres (`.a:has(.x) .b > *`), los del compuesto de su izquierda
    /// (`.b`), cuyo subarbol entero puede cambiar.
    has_subtree_deep: FastMap<u32, ()>,
    has_subtree_any: bool,
    /// Algun `:has()` va seguido de un combinador de hermanos (`.a:has(.x) + .b`): su resultado
    /// afecta tambien a los hermanos posteriores del ancla y a sus descendientes. Los `:has()`
    /// anidados no piden nada mas: sus anclas tambien estan entre los ancestros del cambio y sus
    /// hermanos anteriores.
    has_later: bool,
    /// Conjuntos de invalidacion: para cada nombre que algun selector pide a un ancestro del
    /// sujeto (`.abierto .menu`), los nombres que exigen esos sujetos (`.menu`); `None` si
    /// alguno no exige ninguno. Al cambiar `.abierto` en `<html>` basta con recalcular los
    /// `.menu` de dentro, no el documento entero.
    subtree_sets: FastMap<u32, Option<FastMap<u32, ()>>>,
    /// Nombres que exige el sujeto del selector que se esta registrando (`None`: ninguno).
    cur_subject: Option<Vec<u32>>,
    /// Si el sujeto de esa regla no exige nombres, los del compuesto de su izquierda y el
    /// combinador que los separa.
    cur_left: Option<(Vec<u32>, Combinator)>,
    /// Dentro del argumento de un `:has()`: sus dependencias de hermanos las atiende la
    /// invalidacion de `:has()` (sus anclas), no el recorrido de hermanos.
    in_has: u32,
    /// Para esos sujetos sin nombre de dependencias de hermanos que bajan: los nombres de los
    /// elementos cuyo subarbol (`.t > *`), cuyo hermano siguiente (`.t + *`) o cuyos hermanos
    /// posteriores (`.t ~ *`) pueden ser sujeto.
    pub sibling_deep: FastMap<u32, ()>,
    pub sibling_next: FastMap<u32, ()>,
    pub sibling_after: FastMap<u32, ()>,
    /// Nombres que exigen los compuestos a la izquierda de un `+` o un `~` (`.a` en `.a ~ .b`),
    /// y si alguno no exige ninguno: insertar o quitar un elemento sin ellos, entre dos que
    /// tampoco los tienen, no cambia lo que cumplen sus hermanos por esos combinadores.
    pub sibling_left: FastMap<u32, ()>,
    pub sibling_left_any: bool,
}

/// Elementos de un subarbol que se revisan antes de darlo por relevante para `:has()`.
const MAX_HAS_SCAN: usize = 64;

/// Elementos que nunca tienen los estados que distinguen las pseudoclases.
fn is_metadata(name: &str) -> bool {
    matches!(name, "script" | "style" | "link" | "meta" | "title" | "noscript" | "base")
}

/// Conjunto de nombres ya resumidos (`class_key`, `id_key`...).
pub type NameSet = FastMap<u32, ()>;

pub(crate) fn class_key(s: &str) -> u32 {
    name_hash(s)
}

pub(crate) fn id_key(s: &str) -> u32 {
    name_hash(s) ^ 0x9e37_79b9
}

pub(crate) fn attr_key(s: &str) -> u32 {
    name_hash(s).rotate_left(13) ^ 0x85eb_ca6b
}

fn tag_key(s: &str) -> u32 {
    name_hash(s).rotate_left(7) ^ 0xc2b2_ae35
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
            let named = self.state_names[i].values().any(|m| m & changed.0 != 0);
            if mask & changed.0 != 0 || named {
                flags |= 1 << i;
            }
        }
        flags
    }

    /// Como [`Self::state`], para un elemento concreto: los estados que solo piden compuestos
    /// con un nombre que `e` no tiene no le afectan.
    pub fn state_of(&self, e: &Element, changed: StateFlags) -> u8 {
        let mut flags = 0;
        for (i, mask) in self.states.iter().enumerate() {
            let names = &self.state_names[i];
            let hit = |k: u32| names.get(&k).is_some_and(|m| m & changed.0 != 0);
            let named = !names.is_empty()
                && (hit(tag_key(&e.name.as_str()))
                    || e.attributes.iter().any(|a| {
                        let n = a.name.as_str();
                        hit(attr_key(&n))
                            || *n == *"id" && hit(id_key(&a.value))
                            || *n == *"class" && a.value.split_ascii_whitespace().any(|c| hit(class_key(c)))
                    }));
            if mask & changed.0 != 0 || named {
                flags |= 1 << i;
            }
        }
        flags
    }

    /// `e` podria ser el ancla de algun `:has()`.
    pub fn may_anchor(&self, e: &Element) -> bool {
        self.has_subject_any || has_name(&self.has_subject_keys, e)
    }

    /// Como se acota lo que invalida un cambio dentro de un `:has()`: si el ancla puede ser un
    /// hermano anterior, si arrastra a sus descendientes y si a sus hermanos posteriores.
    pub fn has_reach(&self) -> (bool, bool, bool) {
        (self.has_siblings, self.has_subtree, self.has_later)
    }

    /// Descendientes del ancla de un `:has()` a los que puede afectar su resultado, por los
    /// nombres que deben tener: `None` si pueden ser todos.
    pub fn has_subtree_targets(&self) -> Option<(&NameSet, &NameSet)> {
        (!self.has_subtree_any).then_some((&self.has_subtree_keys, &self.has_subtree_deep))
    }

    /// Insertar o quitar `node`, que iba delante de `next`, puede cambiar el resultado de algun
    /// `:has()`. Ante la duda, si.
    pub fn may_affect_has(&self, doc: &Document, node: NodeId, next: Option<NodeId>) -> bool {
        if !self.has || doc.get(node).is_some_and(|n| n.as_element().is_none() && n.first_child().is_none()) {
            // Texto y comentarios: solo importan a `:empty`.
            return self.has && self.has_empty;
        }
        if self.has_any || doc.get(node).is_none() {
            return true;
        }
        if self.has_adjacent {
            let mut n = next;
            while let Some(x) = n.filter(|x| doc.element(*x).is_none()) {
                n = doc.get(x).and_then(|x| x.next_sibling());
            }
            if n.and_then(|n| doc.element(n)).is_some_and(|e| self.may_match_in_has(e)) {
                return true;
            }
        }
        for (i, n) in std::iter::once(node).chain(doc.descendants(node)).enumerate() {
            if i >= MAX_HAS_SCAN || doc.element(n).is_some_and(|e| self.may_match_in_has(e)) {
                return true;
            }
        }
        false
    }

    fn may_match_in_has(&self, e: &Element) -> bool {
        self.has_stateful && !is_metadata(&e.name.as_str()) || has_name(&self.has_keys, e)
    }

    /// Cambiar en `e` los nombres `keys` (atributo, clases o id que cambian) puede cambiar el
    /// resultado de algun `:has()`: `e` puede cumplir algun compuesto de su argumento, antes o
    /// despues del cambio.
    pub fn attr_may_affect_has(&self, e: &Element, keys: &[u32]) -> bool {
        keys.iter().any(|k| {
            self.names.get(k).is_some_and(|s| s & DEP_HAS != 0)
                && match self.has_gate.get(k) {
                    Some(Some(others)) => has_name(others, e) || keys.iter().any(|x| others.contains_key(x)),
                    // Sin conjunto (o pedido por un estado, como `checked`): puede ser cualquiera.
                    _ => true,
                }
        })
    }

    /// Anota de que nombres depende el argumento de un `:has()`.
    fn scan_has(&mut self, sel: &Selector) {
        for c in sel.compounds.iter() {
            self.has_adjacent |= c.combinator == Combinator::NextSibling;
            self.has_empty |= c.parts.iter().any(contains_empty);
            if c.parts.iter().any(|p| matches!(p, Simple::HasAnchor)) {
                continue;
            }
            self.has_any |= c.parts.iter().any(is_positional);
            self.scan_compound(&c.parts);
            self.gate_compound(&c.parts);
        }
    }

    fn gate_compound(&mut self, parts: &[Simple]) {
        let own: Vec<u32> = parts.iter().filter_map(name_key).collect();
        let mut all = Vec::new();
        referenced_names(parts, &mut all, 0);
        for k in all {
            let others: Vec<u32> = own.iter().copied().filter(|o| *o != k).collect();
            let e = self.has_gate.entry(k).or_insert_with(|| Some(FastMap::default()));
            match e {
                Some(m) if !others.is_empty() => m.extend(others.into_iter().map(|o| (o, ()))),
                _ => *e = None,
            }
        }
    }
    fn scan_compound(&mut self, parts: &[Simple]) {
        if let Some(k) = parts.iter().find_map(name_key) {
            self.has_keys.insert(k, ());
            return;
        }
        for p in parts {
            match p {
                // Sin nombre propio, vale el de cada alternativa.
                Simple::Is(l) | Simple::Where(l) => {
                    for s in l.0.iter() {
                        for c in s.compounds.iter() {
                            self.scan_compound(&c.parts);
                        }
                    }
                    return;
                }
                Simple::Pseudo(p) if is_state(*p) => {
                    self.has_stateful = true;
                    return;
                }
                _ => {}
            }
        }
        self.has_any = true;
    }

    fn add_name(&mut self, key: u32, scope: u8) {
        *self.names.entry(key).or_insert(0) |= scope;
        if scope & DEP_SUBTREE != 0 {
            let e = self.subtree_sets.entry(key).or_insert_with(|| Some(FastMap::default()));
            match (e, &self.cur_subject) {
                (Some(m), Some(keys)) => m.extend(keys.iter().map(|k| (*k, ()))),
                (e, _) => *e = None,
            }
        }
    }

    /// Una dependencia de hermanos que, con `subtree`, alcanza a sus descendientes.
    fn sibling_reach(&mut self, subtree: bool) {
        if subtree && self.in_has == 0 {
            self.sibling_subtree = true;
            match (&self.cur_subject, &self.cur_left) {
                (Some(keys), _) => self.sibling_targets.extend(keys.iter().map(|k| (*k, ()))),
                (None, Some((keys, c))) => {
                    let set = match c {
                        Combinator::NextSibling => &mut self.sibling_next,
                        Combinator::LaterSibling => &mut self.sibling_after,
                        _ => &mut self.sibling_deep,
                    };
                    set.extend(keys.iter().map(|k| (*k, ())));
                }
                (None, None) => self.sibling_any = true,
            }
        }
    }

    /// Registra el inicio o el fin de un `@scope` para la regla de selector `rule`: que un
    /// elemento pase a cumplirlo, o deje de hacerlo, cambia lo que alcanza a la regla, en el
    /// mismo y en sus descendientes.
    pub fn scope_selector(&mut self, limit: &Selector, rule: &Selector) {
        let mut keys = Vec::new();
        self.cur_subject = rule.compounds.first().is_some_and(|c| subject_keys(&c.parts, &mut keys, 0)).then_some(keys);
        self.selector(limit, DEP_SELF | DEP_SUBTREE);
        self.cur_subject = None;
    }

    /// Registra el selector de una regla.
    pub fn rule_selector(&mut self, sel: &Selector) {
        let mut keys = Vec::new();
        self.cur_subject = sel.compounds.first().is_some_and(|c| subject_keys(&c.parts, &mut keys, 0)).then_some(keys);
        let mut left = Vec::new();
        self.cur_left = (self.cur_subject.is_none() && sel.compounds.len() > 1 && subject_keys(&sel.compounds[1].parts, &mut left, 0))
            .then(|| (left, sel.compounds[0].combinator))
            .filter(|(_, c)| matches!(c, Combinator::Descendant | Combinator::Child | Combinator::NextSibling | Combinator::LaterSibling));
        self.selector(sel, DEP_SELF);
        self.cur_subject = None;
        self.cur_left = None;
    }

    /// Elementos de su subarbol a los que puede afectar el cambio de los nombres `keys` en un
    /// elemento, por los nombres que deben tener: `None` si pueden ser todos.
    pub fn subtree_targets(&self, keys: &[u32]) -> Option<FastMap<u32, ()>> {
        let mut out = FastMap::default();
        for k in keys {
            match self.subtree_sets.get(k) {
                Some(Some(m)) => out.extend(m.keys().map(|k| (*k, ()))),
                Some(None) => return None,
                None => {}
            }
        }
        Some(out)
    }

    fn add_state(&mut self, state: StateFlags, scope: u8) {
        for i in 0..self.states.len() {
            if scope & (1 << i) != 0 {
                match self.cur_key {
                    Some(k) => *self.state_names[i].entry(k).or_insert(0) |= state.0,
                    None => self.states[i] |= state.0,
                }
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
        // El compuesto sujeto de un selector anidado (`:is()`, `:not()`...) se aplica al mismo
        // elemento que el compuesto que lo contiene, y hereda su nombre.
        // Los compuestos van de derecha a izquierda: el primero es el sujeto.
        let inherited = self.cur_key;
        // Un solo `+` que no esta a su vez entre hermanos solo mira al elemento anterior.
        let sib = |c: &Compound| matches!(c.combinator, Combinator::NextSibling | Combinator::LaterSibling);
        let n = sel.compounds.len().saturating_sub(1);
        let sibs = sel.compounds[..n].iter().filter(|c| sib(c)).count();
        let near = sibs == 1
            && sel.compounds[..n].iter().all(|c| c.combinator != Combinator::LaterSibling)
            && outer & (DEP_HAS | DEP_SIBLINGS | DEP_ALL_SIBLINGS) == 0;
        self.forward_far |= sibs > 0 && !near;
        for (i, c) in sel.compounds.iter().enumerate() {
            self.cur_key = best_key(&c.parts).or(if i == 0 { inherited } else { None });
            if i > 0 && sib(&sel.compounds[i - 1]) {
                let mut keys = Vec::new();
                if subject_keys(&c.parts, &mut keys, 0) {
                    self.sibling_left.extend(keys.into_iter().map(|k| (k, ())));
                } else {
                    self.sibling_left_any = true;
                }
            }
            if i > 0 {
                scope = match sel.compounds[i - 1].combinator {
                    Combinator::Descendant | Combinator::Child | Combinator::Slot | Combinator::Part => DEP_SUBTREE,
                    Combinator::NextSibling | Combinator::LaterSibling => {
                        self.forward = true;
                        // El compuesto de la derecha no es el sujeto: el cambio de un
                        // hermano llega a descendientes de otro.
                        self.sibling_reach(i > 1 || outer != DEP_SELF);
                        DEP_SIBLINGS
                    }
                };
                // Dentro de `:has()` o de `of S` se conserva tambien ese alcance.
                scope |= outer & (DEP_HAS | DEP_SIBLINGS | DEP_ALL_SIBLINGS);
            }
            if c.parts.iter().any(contains_has) {
                let mut keys = Vec::new();
                if !subject_keys(&c.parts, &mut keys, 0) {
                    self.has_subject_any = true;
                }
                self.has_subject_keys.extend(keys.into_iter().map(|k| (k, ())));
                if i != 0 || outer != DEP_SELF {
                    self.has_subtree = true;
                    let mut left = Vec::new();
                    match &self.cur_subject {
                        Some(keys) => self.has_subtree_keys.extend(keys.iter().map(|k| (*k, ()))),
                        None if outer == DEP_SELF
                            && i >= 1
                            && matches!(sel.compounds[0].combinator, Combinator::Descendant | Combinator::Child)
                            && subject_keys(&sel.compounds[1].parts, &mut left, 0) =>
                        {
                            self.has_subtree_deep.extend(left.into_iter().map(|k| (k, ())));
                        }
                        None => self.has_subtree_any = true,
                    }
                }
                self.has_later |= i > 0 && matches!(sel.compounds[i - 1].combinator, Combinator::NextSibling | Combinator::LaterSibling);
            }
            for p in c.parts.iter() {
                self.simple(p, scope);
            }
        }
        self.cur_key = inherited;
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
            // Estos miran a otros elementos: su nombre no se hereda.
            Simple::Host(Some(l)) => {
                let (k, subject, left) = (self.cur_key.take(), self.cur_subject.take(), self.cur_left.take());
                self.list(l, scope | DEP_SUBTREE);
                (self.cur_key, self.cur_subject, self.cur_left) = (k, subject, left);
            }
            Simple::HostContext(l) => {
                let (k, subject, left) = (self.cur_key.take(), self.cur_subject.take(), self.cur_left.take());
                self.list(l, DEP_SUBTREE);
                (self.cur_key, self.cur_subject, self.cur_left) = (k, subject, left);
            }
            Simple::Part(_) => self.add_attrs(&["part"], scope),
            Simple::Host(None) => {}
            Simple::Has(rel) => {
                self.has = true;
                let k = self.cur_key.take();
                let (subject, left) = (self.cur_subject.take(), self.cur_left.take());
                let sib = |c: &Combinator| matches!(c, Combinator::NextSibling | Combinator::LaterSibling);
                self.has_siblings |= rel.iter().any(|r| sib(&r.combinator) || r.selector.compounds.iter().any(|c| sib(&c.combinator)));
                self.in_has += 1;
                for r in rel.iter() {
                    self.selector(&r.selector, DEP_HAS);
                    self.scan_has(&r.selector);
                }
                self.in_has -= 1;
                self.cur_key = k;
                (self.cur_subject, self.cur_left) = (subject, left);
            }
            Simple::Nth(n) => {
                self.sibling_reach(scope != DEP_SELF);
                match n.kind {
                    NthKind::Child | NthKind::OfType => (self.forward, self.forward_far) = (true, true),
                    NthKind::LastChild | NthKind::LastOfType => (self.backward, self.backward_far) = (true, true),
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
                P::PictureInPicture => self.add_state(F::PICTURE_IN_PICTURE, scope),
                P::Modal => self.add_state(F::MODAL, scope),
                P::PopoverOpen => self.add_state(F::POPOVER_OPEN, scope),
                P::Autofill => self.add_state(F::AUTOFILL, scope),
                P::Playing | P::Paused => self.add_state(F::PLAYING, scope),
                P::Open => self.add_attrs(&["open"], scope),
                // Solo casan con trozos de subtitulos ([`crate::cue`]), nunca con un elemento.
                P::Past | P::Future => {}
                P::Empty => self.empty = true,
                // `:first-child`, `:last-child` y `:only-child` solo cambian en el elemento contiguo al
                // nodo insertado o quitado, salvo que a su vez los mire un hermano.
                P::FirstChild | P::FirstOfType => {
                    self.forward = true;
                    self.forward_far |= *p == P::FirstOfType || scope & (DEP_HAS | DEP_SIBLINGS | DEP_ALL_SIBLINGS) != 0;
                    self.sibling_reach(scope != DEP_SELF);
                }
                P::LastChild | P::LastOfType => {
                    self.backward = true;
                    self.backward_far |= *p == P::LastOfType || scope & (DEP_HAS | DEP_SIBLINGS | DEP_ALL_SIBLINGS) != 0;
                    self.sibling_reach(scope != DEP_SELF);
                }
                P::OnlyChild | P::OnlyOfType => {
                    self.forward = true;
                    self.backward = true;
                    let far = *p == P::OnlyOfType || scope & (DEP_HAS | DEP_SIBLINGS | DEP_ALL_SIBLINGS) != 0;
                    self.forward_far |= far;
                    self.backward_far |= far;
                    self.sibling_reach(scope != DEP_SELF);
                }
                P::Root | P::Scope => {}
            },
            Simple::Universal
            | Simple::Type { .. }
            | Simple::Namespace(_)
            | Simple::DefaultNamespace(_)
            | Simple::Parent(None)
            | Simple::Scoped
            | Simple::HasAnchor => {}
        }
    }
}

/// Nombre que un elemento necesita para cumplir `s`, si es de los que piden uno.
/// Elementos a los que puede afectar anadir o quitar una hoja: los que tienen alguno de `names`,
/// los que tienen alguno de `subtrees` con todo su subarbol y, con `root`, la raiz.
#[derive(Default)]
pub(crate) struct SheetKeys {
    pub names: FastMap<u32, ()>,
    pub subtrees: FastMap<u32, ()>,
    pub root: bool,
}

impl SheetKeys {
    pub fn extend(&mut self, other: SheetKeys) {
        self.names.extend(other.names);
        self.subtrees.extend(other.subtrees);
        self.root |= other.root;
    }
    /// El elemento `e`, que es la raiz si `is_root`, puede verse afectado: `Some(subarbol)`.
    pub fn affects(&self, e: &Element, is_root: bool) -> Option<bool> {
        if has_name(&self.subtrees, e) { Some(true) } else { (is_root && self.root || has_name(&self.names, e)).then_some(false) }
    }
}

/// A que elementos puede afectar `sheet` (vease [`SheetKeys`]): los sujetos de todas sus reglas
/// exigen algun nombre, son `:root`, o son cualquier hijo o descendiente (`.menu > *`) de quien
/// tiene un nombre. Las fuentes no cambian ningun estilo y las animaciones nuevas solo piden que
/// se recalcule algo (la raiz) para buscar a quien las usa. `None` si alguna regla puede aplicarse
/// a cualquiera o la hoja trae otras cosas (capas, importaciones, anidamiento o `:has()`), que
/// piden recalcular todo.
pub(crate) fn sheet_subject_keys(sheet: &StyleSheet) -> Option<SheetKeys> {
    fn selector(sel: &crate::selector::Selector, out: &mut SheetKeys) -> bool {
        if sel.compounds.iter().any(|c| c.parts.iter().any(contains_has)) {
            return false;
        }
        let Some(subject) = sel.compounds.first() else { return false };
        let mut keys = Vec::new();
        if subject_keys(&subject.parts, &mut keys, 0) {
            out.names.extend(keys.into_iter().map(|k| (k, ())));
            return true;
        }
        if subject.parts.iter().any(|p| matches!(p, Simple::Pseudo(crate::selector::PseudoClass::Root))) {
            out.root = true;
            return true;
        }
        let parent = sel.compounds.get(1).filter(|_| matches!(subject.combinator, Combinator::Child | Combinator::Descendant));
        match parent.and_then(|c| best_key(&c.parts)) {
            Some(k) => {
                out.subtrees.insert(k, ());
                true
            }
            None => false,
        }
    }
    fn walk(rules: &[CssRule], out: &mut SheetKeys, depth: u32) -> bool {
        rules.iter().all(|r| match r {
            CssRule::Style(s) => s.rules.is_empty() && s.selectors.0.iter().all(|sel| selector(sel, out)),
            CssRule::Media { rules, .. } | CssRule::Supports { rules, .. } => depth < 8 && walk(rules, out, depth + 1),
            CssRule::FontFace(_) => true,
            // Cambia el valor inicial y la herencia en todo el documento: se rehace todo.
            CssRule::Property(_) => false,
            CssRule::Keyframes(_) => {
                out.root = true;
                true
            }
            _ => false,
        })
    }
    let mut out = SheetKeys::default();
    walk(&sheet.rules, &mut out, 0).then_some(out)
}

/// El nombre mas selectivo que exige un compuesto: id, clase, atributo o, si no, etiqueta.
fn best_key(parts: &[Simple]) -> Option<u32> {
    parts
        .iter()
        .find(|p| matches!(p, Simple::Id(_)))
        .or_else(|| parts.iter().find(|p| matches!(p, Simple::Class(_))))
        .or_else(|| parts.iter().find(|p| matches!(p, Simple::Attr(_))))
        .and_then(name_key)
        .or_else(|| parts.iter().find_map(name_key))
}

fn name_key(s: &Simple) -> Option<u32> {
    match s {
        Simple::Type { name_lower, .. } => Some(tag_key(&name_lower.as_str())),
        Simple::Id(i) => Some(id_key(i)),
        Simple::Class(c) => Some(class_key(c)),
        Simple::Attr(a) => Some(attr_key(&a.name_lower.as_str())),
        _ => None,
    }
}

/// Nombres que pide un compuesto, tambien dentro de `:is()`, `:where()`, `:not()` y `of S`.
fn referenced_names(parts: &[Simple], out: &mut Vec<u32>, depth: u32) {
    for p in parts {
        if let Some(k) = name_key(p) {
            out.push(k);
        }
        let list = match p {
            Simple::Is(l) | Simple::Where(l) | Simple::Not(l) => Some(l),
            Simple::Nth(n) => n.of.as_ref(),
            _ => None,
        };
        if let Some(l) = list.filter(|_| depth < 8) {
            for s in l.0.iter() {
                for c in s.compounds.iter() {
                    referenced_names(&c.parts, out, depth + 1);
                }
            }
        }
    }
}

/// `e` tiene alguno de esos nombres como etiqueta, id, clase o atributo.
pub(crate) fn has_name(keys: &FastMap<u32, ()>, e: &Element) -> bool {
    let hit = |k: u32| keys.contains_key(&k);
    hit(tag_key(&e.name.as_str()))
        || e.attributes.iter().any(|a| {
            let n = a.name.as_str();
            hit(attr_key(&n)) || *n == *"id" && hit(id_key(&a.value)) || *n == *"class" && a.value.split_ascii_whitespace().any(|c| hit(class_key(c)))
        })
}

/// Nombres de los que hace falta alguno para cumplir `parts`; `false` si no se puede decir.
fn subject_keys(parts: &[Simple], out: &mut Vec<u32>, depth: u32) -> bool {
    if let Some(k) = best_key(parts) {
        out.push(k);
        return true;
    }
    let list = parts.iter().find_map(|p| match p {
        Simple::Is(l) | Simple::Where(l) | Simple::Parent(Some(l)) => Some(l),
        _ => None,
    });
    list.is_some_and(|l| depth < 8 && l.0.iter().all(|s| s.compounds.first().is_some_and(|c| subject_keys(&c.parts, out, depth + 1))))
}

fn contains_has(s: &Simple) -> bool {
    match s {
        Simple::Has(_) => true,
        Simple::Is(l) | Simple::Where(l) | Simple::Not(l) | Simple::Parent(Some(l)) => {
            l.0.iter().any(|s| s.compounds.iter().any(|c| c.parts.iter().any(contains_has)))
        }
        Simple::Nth(n) => n.of.as_ref().is_some_and(|l| l.0.iter().any(|s| s.compounds.iter().any(|c| c.parts.iter().any(contains_has)))),
        _ => false,
    }
}

fn contains_empty(s: &Simple) -> bool {
    let list = |l: &SelectorList| l.0.iter().any(|s| s.compounds.iter().any(|c| c.parts.iter().any(contains_empty)));
    match s {
        Simple::Pseudo(PseudoClass::Empty) => true,
        Simple::Has(rel) => rel.iter().any(|r| r.selector.compounds.iter().any(|c| c.parts.iter().any(contains_empty))),
        Simple::Is(l) | Simple::Where(l) | Simple::Not(l) | Simple::Parent(Some(l)) => list(l),
        Simple::Nth(n) => n.of.as_ref().is_some_and(list),
        _ => false,
    }
}

/// El resultado depende de otros elementos, no solo del propio: posicion entre los hermanos,
/// contenido, o un selector complejo anidado.
fn is_positional(s: &Simple) -> bool {
    use PseudoClass as P;
    match s {
        Simple::Is(l) | Simple::Where(l) | Simple::Not(l) | Simple::Parent(Some(l)) => {
            l.0.iter().any(|s| s.compounds.len() != 1 || s.compounds[0].parts.iter().any(is_positional))
        }
        Simple::Nth(_) | Simple::Parent(None) | Simple::Scoped => true,
        Simple::Pseudo(p) => {
            matches!(p, P::Empty | P::FirstChild | P::LastChild | P::OnlyChild | P::FirstOfType | P::LastOfType | P::OnlyOfType | P::Root | P::Scope)
        }
        _ => false,
    }
}

/// Estados de enlaces, controles y elementos con los que se interactua.
fn is_state(p: PseudoClass) -> bool {
    use PseudoClass as P;
    matches!(
        p,
        P::Hover
            | P::Active
            | P::Focus
            | P::FocusVisible
            | P::FocusWithin
            | P::Link
            | P::Visited
            | P::AnyLink
            | P::Checked
            | P::Indeterminate
            | P::Disabled
            | P::Enabled
            | P::Required
            | P::Optional
            | P::PlaceholderShown
            | P::Default
            | P::Valid
            | P::Invalid
            | P::InRange
            | P::OutOfRange
            | P::UserValid
            | P::UserInvalid
            | P::Fullscreen
            | P::PictureInPicture
            | P::Modal
            | P::PopoverOpen
            | P::Open
            | P::Autofill
            | P::Playing
            | P::Paused
    )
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
    /// Reglas que estan en mas de un indice (las de `:is()` con varias claves): las unicas que
    /// pueden salir repetidas entre los candidatos.
    multi: Vec<bool>,
    /// Cuantas reglas llevan cada clave en el sujeto (ver `Stylist::index_from`).
    key_rules: FastMap<Bucket, u32>,
    /// Cadenas de condiciones de contenedor; la 0 esta vacia.
    pub containers: Vec<Vec<Rc<ContainerCondition>>>,
    /// Alguna condicion usa unidades relativas al contenedor.
    pub relative_containers: bool,
    /// Hay reglas de `@starting-style`.
    pub has_starting: bool,
    /// Alguna regla de un pseudoelemento declara transiciones o animaciones.
    pub moves_pseudos: bool,
    pub keyframes: HashMap<Rc<str>, Rc<KeyframesRule>>,
    pub font_faces: Vec<Rc<FontFaceRule>>,
    /// Reglas `@property`, de menor a mayor prioridad.
    pub properties: Vec<Rc<Registration>>,
    pub deps: Deps,
    /// Resultado de cada consulta de medios evaluada, en orden.
    pub media_results: Vec<bool>,
    /// Hay reglas para algun pseudoelemento.
    pub has_pseudo_rules: bool,
    /// Reglas cuyo sujeto es `:host`, `::slotted()` o `::part()`: no van en los indices.
    pub host_rules: Vec<u32>,
    pub slotted_rules: Vec<u32>,
    pub part_rules: Vec<u32>,
    /// Los `@scope` con reglas, en orden: `Rule::scope` es su posicion mas uno.
    pub scopes: Vec<ScopeDef>,
    /// Hojas recorridas, contando las inactivas: cada `@scope` sabe de cual es.
    sheets: u32,
    /// Algun `@scope` no dice donde empieza.
    pub implicit_scopes: bool,
}

struct Walk<'a> {
    device: &'a Device,
    origin: Origin,
    layers: Layers,
    /// Capa (indice local) de cada regla anadida en este origen.
    rule_layers: Vec<(usize, Option<usize>)>,
    /// Las `@property` de este origen con su capa.
    properties: Vec<(Rc<Registration>, Option<usize>)>,
    /// El `@scope` que se esta recorriendo (0 fuera de todos) y la posicion de su hoja.
    scope: u32,
    sheet: u32,
    /// Se esta dentro de un `@starting-style`.
    starting: bool,
}

impl Stylist {
    pub fn build(sheets: &[(Rc<StyleSheet>, Origin)], device: &Device) -> Self {
        let mut st = Self { containers: vec![Vec::new()], sheets: sheets.len() as u32, ..Self::default() };
        for origin in [Origin::UserAgent, Origin::User, Origin::Author] {
            let mut walk =
                Walk { device, origin, layers: Layers::default(), rule_layers: Vec::new(), properties: Vec::new(), scope: 0, sheet: 0, starting: false };
            for (position, (sheet, _)) in sheets.iter().enumerate().filter(|s| s.1.1 == origin) {
                walk.sheet = position as u32;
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
            // Gana la ultima: se ordenan por capa conservando el orden de las hojas.
            walk.properties.sort_by_key(|p| p.1.map_or(UNLAYERED, |l| ranks[l]));
            st.properties.extend(walk.properties.into_iter().map(|p| p.0));
        }
        st.index_from(0);
        st
    }

    /// Anade al final las reglas de una hoja de autor, como si fuera la ultima al construir la
    /// tabla (las paginas van anadiendo `<style>`: rehacer la tabla entera costaba un 5 % del
    /// tiempo de YouTube). `false`, sin tocar nada, si la hoja usa capas, que cambian el orden de
    /// las de antes: entonces hay que rehacerla.
    pub fn append(&mut self, sheet: &StyleSheet, device: &Device) -> bool {
        if uses_layers(&sheet.rules, 0) {
            return false;
        }
        let start = self.rules.len();
        let layers = Layers::default();
        let mut walk =
            Walk { device, origin: Origin::Author, layers, rule_layers: Vec::new(), properties: Vec::new(), scope: 0, sheet: self.sheets, starting: false };
        self.sheets += 1;
        let active = !sheet.disabled && sheet.media.matches(device);
        self.media_results.push(active);
        if active {
            self.walk(&sheet.rules, &mut walk, None, None, 0, 0);
        }
        for (rule, _) in walk.rule_layers {
            self.rules[rule].layer = UNLAYERED;
        }
        self.properties.extend(walk.properties.into_iter().map(|p| p.0));
        self.index_from(start);
        true
    }

    /// Mete en los indices las reglas desde `start`.
    fn index_from(&mut self, start: usize) {
        let st = self;
        // Cuantas reglas llevan cada clave en el sujeto (clase, id, etiqueta o atributo), para
        // indexar cada una por la mas rara: `.comun.rara` va con `rara`, no con todas las de
        // `comun`. Las hojas que se anaden despues suman sus cuentas a las de antes.
        let mut seen = Vec::new();
        for rule in &st.rules[start..] {
            seen.clear();
            rule.selector().subject_keys(&mut seen);
            for (i, b) in seen.iter().enumerate() {
                if !seen[..i].contains(b) {
                    *st.key_rules.entry(*b).or_default() += 1;
                }
            }
        }
        let key_rules = std::mem::take(&mut st.key_rules);
        let weight = |b: &Bucket| key_rules.get(b).copied().unwrap_or(0);
        if !st.multi.is_empty() {
            st.multi.resize(st.rules.len(), false);
        }
        for (i, rule) in st.rules.iter().enumerate().skip(start) {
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
            rule.selector().buckets(&mut buckets, &weight);
            if rule.scope != 0 {
                let scope = &st.scopes[rule.scope as usize - 1];
                // La raiz puede ser el anfitrion del arbol de sombra, que no sale por nombres.
                if scope.may_be_host() && crate::scope::may_be_root(rule.selector()) {
                    st.host_rules.push(i as u32);
                }
                // Sin nombre propio, valen los de la raiz: `@scope (.tarjeta) { :scope {} }`.
                if rule.at_root
                    && buckets == [Bucket::Universal]
                    && let Some(start) = &scope.start
                {
                    let mut own = Vec::new();
                    start.0.iter().for_each(|s| s.buckets(&mut own, &weight));
                    if !own.contains(&Bucket::Universal) {
                        buckets = own;
                    }
                }
            }
            if buckets.len() > 1 {
                if st.multi.is_empty() {
                    st.multi = vec![false; st.rules.len()];
                }
                st.multi[i] = true;
            }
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
        st.key_rules = key_rules;
    }

    fn add(&mut self, walk: &mut Walk, list: &SelectorList, block: &Rc<DeclarationBlock>, layer: Option<usize>, container: u32) {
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
            self.deps.rule_selector(sel);
            let mut scope = walk.scope;
            while scope != 0 {
                let def = &self.scopes[scope as usize - 1];
                for limit in def.start.iter().chain(&def.end).flat_map(|l| l.0.iter()) {
                    self.deps.scope_selector(limit, sel);
                }
                scope = def.parent;
            }
            self.has_pseudo_rules |= sel.pseudo_element.is_some();
            let motion = LonghandId::transition_property.index()..=LonghandId::animation_composition.index();
            self.moves_pseudos |=
                sel.pseudo_element.is_some() && block.declarations().iter().any(|d| matches!(d.id, DeclId::Longhand(id) if motion.contains(&id.index())));
            walk.rule_layers.push((self.rules.len(), layer));
            let mut hashes = sel.ancestor_hashes();
            crate::scope::root_hashes(&self.scopes, walk.scope, sel, &mut hashes);
            self.rules.push(Rule {
                list: list.clone(),
                index: index as u32,
                block: block.clone(),
                specificity: sel.specificity,
                origin: walk.origin,
                layer: UNLAYERED,
                order: self.rules.len() as u32,
                pseudo: sel.pseudo_element,
                hashes,
                container,
                scope: walk.scope,
                at_root: walk.scope != 0 && crate::scope::requires_root(sel),
                has_normal,
                has_important,
                starting: walk.starting,
            });
            self.has_starting |= walk.starting;
        }
    }

    // La profundidad esta acotada por la de las reglas y la de los `@import`.
    fn walk(&mut self, rules: &[CssRule], walk: &mut Walk, parent: Option<&SelectorList>, layer: Option<usize>, container: u32, import_depth: usize) {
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
                    self.relative_containers |= condition.is_relative();
                    self.containers.push(chain);
                    let c = (self.containers.len() - 1) as u32;
                    self.walk(rules, walk, parent, layer, c, import_depth);
                }
                CssRule::StartingStyle { rules } => {
                    let outer = std::mem::replace(&mut walk.starting, true);
                    self.walk(rules, walk, parent, layer, container, import_depth);
                    walk.starting = outer;
                }
                CssRule::Scope(s) => {
                    let outer = walk.scope;
                    self.implicit_scopes |= s.start.is_none();
                    self.scopes.push(ScopeDef { start: s.start.clone(), end: s.end.clone(), parent: outer, sheet: walk.sheet });
                    walk.scope = self.scopes.len() as u32;
                    let anchor = SelectorList::scope_anchor();
                    self.walk(&s.rules, walk, Some(&anchor), layer, container, import_depth);
                    walk.scope = outer;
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
                // Sin familia o sin fuentes, la regla se ve en el CSSOM pero no define nada.
                CssRule::FontFace(f) if !f.family.is_empty() && !f.sources.is_empty() => self.font_faces.push(f.clone()),
                CssRule::FontFace(_) => {}
                CssRule::Keyframes(k) => {
                    self.keyframes.insert(k.name.clone(), k.clone());
                }
                CssRule::Property(p) => walk.properties.push((p.registration.clone(), layer)),
                CssRule::Namespace { .. } | CssRule::Page { .. } | CssRule::Unknown { .. } => {}
            }
        }
    }

    /// Indices, sin repetir, de las reglas que podrian aplicarse al elemento. No van ordenados: la
    /// cascada ordena despues lo que coincide, y ordenar aqui (cientos de indices por elemento)
    /// se llevaba buena parte del recalculo de estilo.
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
        if !self.multi.is_empty() {
            let mut seen: Vec<u32> = Vec::new();
            out.retain(|r| {
                if !self.multi.get(*r as usize).copied().unwrap_or(false) {
                    return true;
                }
                if seen.contains(r) {
                    return false;
                }
                seen.push(*r);
                true
            });
        }
    }
}

/// La hoja usa capas (`@layer` o `@import ... layer`), tambien en sus `@import`.
fn uses_layers(rules: &[CssRule], depth: usize) -> bool {
    rules.iter().any(|r| match r {
        CssRule::Layer { .. } | CssRule::LayerStatement(_) => true,
        CssRule::Import(i) => i.layer.is_some() || (depth < MAX_IMPORT_DEPTH && i.sheet.as_ref().is_some_and(|s| uses_layers(&s.rules, depth + 1))),
        CssRule::Style(s) => uses_layers(&s.rules, depth),
        CssRule::Media { rules, .. } | CssRule::Supports { rules, .. } | CssRule::Container { rules, .. } | CssRule::StartingStyle { rules } => {
            uses_layers(rules, depth)
        }
        CssRule::Scope(s) => uses_layers(&s.rules, depth),
        _ => false,
    })
}
