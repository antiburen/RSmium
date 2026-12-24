//! Lo que cita nodos sin envoltorio y los tiene que seguir sujetando cuando dejan su arbol: las
//! `NodeList` estaticas y los rangos vivos. Mientras ningun nodo citado salga de su arbol basta el
//! guardian del arbol en el que estaban; solo entonces se sujetan los que se van.

use crate::cx::{Cx, Res, Slab};
use crate::obj::{NodeListData, ObjData};
use crate::range::RangeData;
use rsm_dom::{FastMap, NodeId};
use rsm_js::{Runtime, Value};

#[derive(Default)]
pub(crate) struct Holds {
    /// Listas (dato y objeto) aun sin apuntar en `by_node`: apuntarlas al crearlas encareceria
    /// cada `querySelectorAll`, y casi ninguna llega a ver como se va un nodo suyo.
    fresh: Vec<(u64, Value)>,
    /// Con cuantas en `fresh` se quitan las que ya no existen.
    compact_at: usize,
    /// Dato de cada lista apuntada -> la lista.
    lists: FastMap<u64, Value>,
    /// Nodo -> una lista que lo cita y todavia no lo sujeta; las demas, en `more`.
    by_node: FastMap<NodeId, u64>,
    more: FastMap<NodeId, Vec<u64>>,
    /// Dato de cada rango vivo -> el rango.
    pub(crate) ranges: FastMap<u64, Value>,
}

impl Holds {
    /// La lista `d`, que citaba `items`, ya no existe.
    pub(crate) fn forget_list(&mut self, d: u64, items: &[NodeId]) {
        if self.lists.remove(&d).is_none() {
            return;
        }
        for &n in items {
            if self.by_node.get(&n) == Some(&d) {
                match self.more.get_mut(&n).and_then(Vec::pop) {
                    Some(other) => self.by_node.insert(n, other),
                    None => self.by_node.remove(&n),
                };
            } else if let Some(l) = self.more.get_mut(&n) {
                l.retain(|&x| x != d);
            }
            if self.more.get(&n).is_some_and(Vec::is_empty) {
                self.more.remove(&n);
            }
        }
    }

    /// Apunta por nodo las listas nuevas que sigan existiendo.
    fn index(&mut self, objs: &Slab) {
        for (d, list) in self.fresh.drain(..) {
            let Some(ObjData::NodeList(NodeListData::Static(items))) = objs.get(d) else { continue };
            self.lists.insert(d, list);
            for &n in items.iter() {
                if *self.by_node.entry(n).or_insert(d) != d {
                    self.more.entry(n).or_default().push(d);
                }
            }
        }
    }
}

/// El objeto de dato `d`, si el recolector no se lo ha llevado.
fn alive(rt: &Runtime, v: Option<Value>, d: u64) -> Option<Value> {
    v.filter(|&v| rt.weak_host_data(v).is_some_and(|x| x.1 == d))
}

impl Cx {
    /// Apunta la lista estatica `list`, que cita `items`. Con `apart`, alguno puede estar en otro
    /// arbol que el que la lista sujeta (`root`): esos se sujetan ya.
    pub(crate) fn hold_list(&self, rt: &mut Runtime, list: Value, items: &[NodeId], root: NodeId, apart: bool) -> Res<()> {
        let Some((_, d)) = rt.host_data(list) else { return Ok(()) };
        {
            let mut s = self.s.borrow_mut();
            let s = &mut *s;
            let h = &mut s.holds;
            h.fresh.push((d, list));
            if h.fresh.len() >= h.compact_at.max(64) {
                h.fresh.retain(|&(d, _)| s.objs.get(d).is_some());
                h.compact_at = h.fresh.len() * 2;
            }
        }
        if apart {
            for &n in items {
                if self.tree_root(n) != root {
                    let w = self.wrap(rt, n)?;
                    keep(rt, list, w);
                }
            }
        }
        Ok(())
    }

    /// `top` sale de su arbol con lo que lleva: las listas que citan algo de dentro pasan a
    /// sujetarlo nodo a nodo, y los rangos con un extremo dentro, a sujetar su arbol nuevo.
    pub(crate) fn hold_moved(&self, rt: &mut Runtime, top: NodeId) -> Res<()> {
        let listed = {
            let s = self.s.borrow();
            !s.holds.fresh.is_empty() || !s.holds.by_node.is_empty()
        };
        if listed {
            self.hold_listed(rt, top)?;
        }
        self.hold_ranges(rt, top)
    }

    fn hold_listed(&self, rt: &mut Runtime, top: NodeId) -> Res<()> {
        let mut found = Vec::new();
        {
            let mut s = self.s.borrow_mut();
            let s = &mut *s;
            let h = &mut s.holds;
            h.index(&s.objs);
            if !h.by_node.is_empty() {
                self.doc().any_in_subtree(top, |n| {
                    if let Some(d) = h.by_node.remove(&n) {
                        found.push((n, d));
                        if let Some(more) = h.more.remove(&n) {
                            found.extend(more.into_iter().map(|d| (n, d)));
                        }
                    }
                    false
                });
            }
        }
        for (n, d) in found {
            let list = self.s.borrow().holds.lists.get(&d).copied();
            if let Some(list) = alive(rt, list, d) {
                let w = self.wrap(rt, n)?;
                keep(rt, list, w);
            }
        }
        Ok(())
    }

    fn hold_ranges(&self, rt: &mut Runtime, top: NodeId) -> Res<()> {
        if !crate::range::has_live(self) {
            return Ok(());
        }
        for d in crate::range::ranges(self) {
            let Some((v, r)) = self.live_range(rt, d) else { continue };
            // Los extremos del arbol de luz ya salieron con el ajuste del rango: quedan los de
            // sus raices de sombra y contenidos de plantilla. Y si sale el nodo por cuyo
            // envoltorio sujetaba el arbol (una raiz que habia entrado en el), deja de sujetarlo.
            let mut again = self.doc().holds(top, r.start.0) || self.doc().holds(top, r.end.0);
            for key in ["ks", "ke"] {
                let k = self.slot_get(rt, v, key)?;
                again |= self.node_of(rt, k).is_some_and(|n| self.doc().holds(top, n));
            }
            if again {
                crate::range::pin_ends(self, rt, v, r)?;
            }
        }
        Ok(())
    }

    /// Para `debug_assert`: los rangos con un extremo o un guardian dentro de `top` sujetan los arboles donde estan sus extremos.
    pub(crate) fn ranges_kept(&self, rt: &mut Runtime, top: NodeId) -> bool {
        let main = self.doc().root();
        crate::range::ranges(self).into_iter().all(|d| {
            let Some((v, r)) = self.live_range(rt, d) else { return true };
            [("ks", r.start.0), ("ke", r.end.0)].into_iter().all(|(key, end)| {
                let held = self.slot_get(rt, v, key).ok().and_then(|k| self.node_of(rt, k));
                let near = self.doc().holds(top, end) || held.is_some_and(|h| self.doc().holds(top, h));
                !near || held.map_or(main, |h| self.tree_root(h)) == self.tree_root(end)
            })
        })
    }

    /// Para `debug_assert`: ni un rango ni una lista vivos citan algo del subarbol de `root`. De cada lista, primero el dato: en `fresh` quedan muertas.
    pub(crate) fn unreferenced(&self, rt: &Runtime, root: NodeId) -> bool {
        let inside = |n: NodeId| self.doc().holds(root, n);
        let ranged = crate::range::ranges(self).into_iter().any(|d| self.live_range(rt, d).is_some_and(|(_, r)| inside(r.start.0) || inside(r.end.0)));
        let s = self.s.borrow();
        let listed = s.holds.fresh.iter().copied().chain(s.holds.lists.iter().map(|(&d, &v)| (d, v))).any(|(d, v)| {
            matches!(s.objs.get(d), Some(ObjData::NodeList(NodeListData::Static(items))) if items.iter().any(|&n| inside(n))) && alive(rt, Some(v), d).is_some()
        });
        !ranged && !listed
    }

    /// El rango vivo de dato `d`: su objeto y sus extremos.
    fn live_range(&self, rt: &Runtime, d: u64) -> Option<(Value, RangeData)> {
        let s = self.s.borrow();
        let Some(ObjData::Range(r)) = s.objs.get(d) else { return None };
        Some((alive(rt, s.holds.ranges.get(&d).copied(), d)?, **r))
    }
}

/// La lista sujeta el envoltorio `w`, y con el su nodo vaya donde vaya.
fn keep(rt: &mut Runtime, list: Value, w: Value) {
    let mut set = rt.host_link(list);
    if !set.is_object() {
        set = rt.new_host_set(list);
        rt.set_host_link(list, set);
    }
    rt.host_set_insert(set, w);
}
