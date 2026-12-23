//! `@scope`: que elementos son raiz de cada alcance, hasta donde llega desde ella y a que
//! distancia queda del elemento que se compara (su proximidad en la cascada).

use crate::matching::MatchContext;
use crate::selector::{Combinator, PseudoClass, Selector, SelectorList, Simple};
use crate::stylist::Rule;
use crate::util::name_hash;
use rsm_dom::NodeId;
use std::rc::Rc;

/// Candidatas a raiz de un alcance que se miran por elemento, las mas cercanas: acota el coste de
/// un selector de inicio que cumple casi cualquier ancestro de un arbol muy hondo, cada una con
/// su busqueda de limites.
const MAX_ROOTS: usize = 64;

/// Un `@scope` de una hoja activa.
pub(crate) struct ScopeDef {
    /// `None`: la raiz es el padre del elemento que trae la hoja.
    pub start: Option<SelectorList>,
    pub end: Option<SelectorList>,
    /// El `@scope` que lo contiene, como en `Rule::scope`.
    pub parent: u32,
    /// Posicion de su hoja entre las que forman la tabla.
    pub sheet: u32,
}

impl ScopeDef {
    /// Si su raiz puede ser el anfitrion de un arbol de sombra.
    pub fn may_be_host(&self) -> bool {
        self.start.as_ref().is_none_or(|l| l.0.iter().any(|s| s.compounds.iter().any(|c| c.parts.iter().any(|p| matches!(p, Simple::Host(_))))))
    }
}

/// Añade al filtro de ancestros de `sel`, una regla del alcance `id`, los nombres que pide la
/// raiz. Solo si la regla es relativa a un descendiente de ella: entonces la raiz es un ancestro
/// del sujeto, y sin un ancestro con esos nombres no hay alcance.
pub(crate) fn root_hashes(defs: &[ScopeDef], mut id: u32, sel: &Selector, hashes: &mut [u32; 4]) {
    let below = matches!(&sel.compounds[..], [.., before, first]
        if matches!(first.parts[..], [Simple::Scoped]) && matches!(before.combinator, Combinator::Child | Combinator::Descendant));
    if !below {
        return;
    }
    // Las raices de los de fuera contienen a la de dentro: valen tambien.
    while id != 0 {
        let def = &defs[id as usize - 1];
        if let Some([start]) = def.start.as_ref().map(|l| &l.0[..]) {
            for part in start.compounds.first().into_iter().flat_map(|c| c.parts.iter()) {
                let hash = match part {
                    Simple::Id(s) | Simple::Class(s) => name_hash(s),
                    Simple::Type { name_lower, .. } => name_hash(&name_lower.as_str()),
                    _ => continue,
                };
                // El cero marca hueco libre.
                if let Some(free) = hashes.iter_mut().find(|h| **h == 0) {
                    *free = hash.max(1);
                }
            }
        }
        id = def.parent;
    }
}

/// Si el sujeto de `sel` solo puede ser la raiz: lleva `:scope` o es el ancla (`&` directo en
/// `@scope`, declaraciones sueltas).
pub(crate) fn requires_root(sel: &Selector) -> bool {
    sel.compounds.first().is_some_and(|c| {
        c.parts.iter().any(|p| match p {
            Simple::Scoped | Simple::Pseudo(PseudoClass::Scope) => true,
            Simple::Parent(Some(l)) => l.0.iter().all(requires_root),
            _ => false,
        })
    })
}

/// Si el sujeto puede ser la propia raiz sin pedirlo del todo (`:is(:scope, .a)`): hay que
/// probarlo tambien contra el anfitrion cuando la raiz puede serlo.
pub(crate) fn may_be_root(sel: &Selector) -> bool {
    requires_root(sel)
        || sel.compounds.first().is_some_and(|c| c.parts.iter().any(|p| matches!(p, Simple::Is(l) | Simple::Where(l) if l.0.iter().any(may_be_root))))
}

/// Raices que alcanzan a un elemento, de la mas cercana a la mas lejana, con su distancia en
/// elementos.
pub(crate) type Roots = Rc<[(NodeId, u32)]>;

/// Lo calculado para el elemento que se compara: muchas reglas comparten `@scope`.
#[derive(Default)]
pub(crate) struct RootCache(Vec<(u32, Roots)>);

impl RootCache {
    pub fn clear(&mut self) {
        self.0.clear();
    }
}

/// Lo que hace falta para buscar las raices de los alcances de una tabla de reglas.
pub(crate) struct Scopes<'a, 'd> {
    pub cx: &'a MatchContext<'d>,
    pub defs: &'a [ScopeDef],
    /// Raiz implicita de cada hoja de la tabla (ver [`ScopeDef::start`]).
    pub implicit: &'a [Option<NodeId>],
}

impl Scopes<'_, '_> {
    /// Compara `rule`, de un `@scope`, con `node`: la distancia a la raiz mas cercana con la que
    /// coincide. Con `at_root` la unica raiz posible es el propio elemento. Fuera de linea para
    /// que las reglas sin `@scope` no carguen con ello.
    #[inline(never)]
    pub fn matches(&self, cache: &mut RootCache, rule: &Rule, node: NodeId) -> Option<u32> {
        let (id, sel) = (rule.scope, rule.selector());
        let def = &self.defs[id as usize - 1];
        if rule.at_root {
            let outer = (def.parent != 0).then(|| self.roots(cache, def.parent, node));
            let ok = self.is_root(def, node, 0, outer.as_deref()) && !self.limited(def, node, node);
            return (ok && self.cx.matches_scoped(sel, node, Some(node))).then_some(0);
        }
        let roots = self.roots(cache, id, node);
        roots.iter().find(|r| self.cx.matches_scoped(sel, node, Some(r.0))).map(|r| r.1)
    }

    fn roots(&self, cache: &mut RootCache, id: u32, node: NodeId) -> Roots {
        if let Some(c) = cache.0.iter().find(|c| c.0 == id) {
            return c.1.clone();
        }
        let def = &self.defs[id as usize - 1];
        let outer = (def.parent != 0).then(|| self.roots(cache, def.parent, node));
        let mut out = Vec::new();
        // Sin ninguna raiz del de fuera no hay donde buscar.
        let mut at = outer.as_ref().is_none_or(|o| !o.is_empty()).then_some(node);
        let (mut hops, mut candidates) = (0, 0);
        while let Some(a) = at {
            if self.is_root(def, a, hops, outer.as_deref()) {
                if !self.limited(def, a, node) {
                    out.push((a, hops));
                }
                candidates += 1;
                if candidates == MAX_ROOTS {
                    break;
                }
            }
            at = self.cx.parent_element(a);
            hops += 1;
        }
        let out: Roots = out.into();
        cache.0.push((id, out.clone()));
        out
    }

    /// Si `a`, a `hops` elementos del que se compara, es raiz de `def`. En un `@scope` anidado
    /// tiene que caer dentro de alguna raiz del de fuera.
    fn is_root(&self, def: &ScopeDef, a: NodeId, hops: u32, outer: Option<&[(NodeId, u32)]>) -> bool {
        let test = |root: Option<NodeId>| match &def.start {
            Some(list) => list.0.iter().any(|s| self.cx.matches_scoped(s, a, root)),
            None => self.implicit.get(def.sheet as usize).copied().flatten() == Some(a),
        };
        match outer {
            None => test(None),
            Some(outer) => outer.iter().filter(|o| o.1 >= hops).any(|o| test(Some(o.0))),
        }
    }

    /// Si entre `node` y la raiz `root`, ambos incluidos, hay un limite.
    fn limited(&self, def: &ScopeDef, root: NodeId, node: NodeId) -> bool {
        let Some(end) = &def.end else { return false };
        let mut at = Some(node);
        while let Some(e) = at {
            if end.0.iter().any(|s| self.cx.matches_scoped(s, e, Some(root))) {
                return true;
            }
            if e == root {
                break;
            }
            at = self.cx.parent_element(e);
        }
        false
    }
}
