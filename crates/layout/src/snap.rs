//! `scroll-snap` (CSS Scroll Snap 1): a donde va a parar un desplazamiento. Las posiciones de
//! ajuste salen de las cajas con `scroll-snap-align` de cada contenedor; las reglas, medidas en
//! Chrome 159: `proximity` ajusta a menos de un tercio del puerto, y un area mayor que el puerto
//! admite cualquier posicion en la que lo cubra.

use crate::Layout;
use crate::classify::is_scroller;
use crate::fragment::frag_flag;
use crate::query::{Geometry, ScrollMetrics};
use crate::tree::{NONE, Part, flag::OVERFLOW_TO_VIEWPORT};
use rsm_css::ComputedStyle;
use rsm_css::values::{AutoLength, Direction, ScrollSnapStop, SnapAlign, SnapAxis, WritingMode};
use rsm_dom::NodeId;

/// Posicion de ajuste en un eje: de `lo` a `hi` (iguales salvo si el area es mayor que el puerto).
#[derive(Clone, Copy)]
struct Snap {
    lo: f32,
    hi: f32,
    stop: bool,
    node: NodeId,
}

/// Lo que se ajusta en cada eje: (x, y).
type Axes<T> = [T; 2];

struct Container {
    /// Fragmento colocado del contenedor.
    placed: u32,
    /// Puerto de ajuste: inicio y longitud en cada eje, relativos al fragmento.
    port: Axes<(f32, f32)>,
    on: Axes<bool>,
    mandatory: bool,
    /// El inicio del eje esta al final (derecha).
    reversed: bool,
    vertical: bool,
}

/// El elemento al que quedo ajustado cada eje de un contenedor.
pub(crate) type Snapped = Axes<Option<NodeId>>;

impl Layout {
    /// El estilo que decide el ajuste de `node`: el de su caja (para la raiz, el del elemento).
    fn snap_style(&self, node: NodeId) -> Option<&ComputedStyle> {
        let b = self.tree.box_of(node)?;
        Some(&self.tree.b(b).style)
    }

    /// El documento ajusta sus desplazamientos.
    pub fn root_snaps(&self) -> bool {
        self.tree.root != NONE && self.tree.b(self.tree.root).style.misc.scroll_snap_type.axis.is_some()
    }

    /// El contenedor `node` ajusta sus desplazamientos.
    pub fn snaps(&self, node: NodeId) -> bool {
        self.snap_style(node).is_some_and(|s| s.misc.scroll_snap_type.axis.is_some())
    }

    fn snap_container(&self, g: &Geometry, node: NodeId) -> Option<Container> {
        let style = self.snap_style(node)?;
        let ty = style.misc.scroll_snap_type;
        let axis = ty.axis?;
        let root = self.tree.root != NONE && self.tree.b(self.tree.root).node == Some(node);
        let placed = if root {
            0
        } else {
            let b = self.tree.box_of(node)?;
            g.fragments(b).next()?
        };
        let p = self.frag_in(g, placed).padding_box();
        let vertical = style.text.writing_mode != WritingMode::HorizontalTb;
        let pad = |v: &AutoLength, base: f32| match v {
            AutoLength::Length(l) => l.resolve(base).max(0.0),
            AutoLength::Auto => 0.0,
        };
        let m = &style.misc;
        let (l, r) = (pad(&m.scroll_padding_left, p.w), pad(&m.scroll_padding_right, p.w));
        let (t, b) = (pad(&m.scroll_padding_top, p.h), pad(&m.scroll_padding_bottom, p.h));
        let (block, inline) = (usize::from(!vertical), usize::from(vertical));
        let mut on = [false; 2];
        match axis {
            SnapAxis::X => on[0] = true,
            SnapAxis::Y => on[1] = true,
            SnapAxis::Both => on = [true; 2],
            SnapAxis::Block => on[block] = true,
            SnapAxis::Inline => on[inline] = true,
        }
        Some(Container {
            placed,
            port: [(p.x + l, (p.w - l - r).max(0.0)), (p.y + t, (p.h - t - b).max(0.0))],
            on,
            mandatory: ty.mandatory,
            reversed: style.text.direction == Direction::Rtl && !vertical,
            vertical,
        })
    }

    /// Las posiciones de ajuste de cada eje. `at` es la posicion buscada: en un eje solo cuentan
    /// las areas que se verian en el otro.
    fn snap_positions(&self, geo: &Geometry, c: &Container, m: &ScrollMetrics, at: (f32, f32)) -> Axes<Vec<Snap>> {
        let mut out: Axes<Vec<Snap>> = [Vec::new(), Vec::new()];
        let end = geo.subtree_end(c.placed);
        let target = [at.0, at.1];
        let range = [(m.min_left, m.max_left), (0.0, m.max_top)];
        let mut i = c.placed + 1;
        while i < end {
            let placed = geo.placed[i as usize];
            let f = self.store.get(placed.frag);
            let next = i + 1;
            if f.flags & (frag_flag::VIEWPORT | frag_flag::TABLE_GRID) != 0 {
                i = next;
                continue;
            }
            // Lo fijo no se desplaza con el contenedor.
            if f.flags & frag_flag::FIXED != 0 {
                i = geo.subtree_end(i);
                continue;
            }
            let b = self.tree.b(f.bx);
            // Las areas de dentro de otro contenedor de desplazamiento son suyas.
            let nested = is_scroller(&b.style) && !b.is(OVERFLOW_TO_VIEWPORT);
            i = if nested { geo.subtree_end(i) } else { next };
            let align = b.style.misc.scroll_snap_align;
            let (Some(node), Part::Element) = (b.node, b.part) else { continue };
            if align.block == SnapAlign::None && align.inline == SnapAlign::None {
                continue;
            }
            let (mut x, mut y) = (0.0, 0.0);
            let mut k = if nested { geo.placed[..next as usize - 1].len() as u32 } else { next - 1 };
            while k != c.placed && k != NONE {
                let p = geo.placed[k as usize];
                (x, y) = (x + p.x, y + p.y);
                k = p.parent;
            }
            let s = &b.style.misc;
            let area = [
                (x - s.scroll_margin_left.0, f.w + s.scroll_margin_left.0 + s.scroll_margin_right.0),
                (y - s.scroll_margin_top.0, f.h + s.scroll_margin_top.0 + s.scroll_margin_bottom.0),
            ];
            let aligns = if c.vertical { [align.block, align.inline] } else { [align.inline, align.block] };
            for axis in 0..2 {
                let other = 1 - axis;
                let (mut how, (lo, len), (port, plen)) = (aligns[axis], area[axis], c.port[axis]);
                if !c.on[axis] || how == SnapAlign::None {
                    continue;
                }
                // En el otro eje, el area tiene que verse en el puerto.
                let (seen, (olo, olen)) = (target[other], c.port[other]);
                if area[other].0 - seen >= olo + olen || area[other].0 + area[other].1 - seen <= olo {
                    continue;
                }
                if axis == 0 && c.reversed {
                    how = match how {
                        SnapAlign::Start => SnapAlign::End,
                        SnapAlign::End => SnapAlign::Start,
                        o => o,
                    };
                }
                let (mut from, mut to) = if len > plen {
                    (lo - port, lo + len - (port + plen))
                } else {
                    let p = match how {
                        SnapAlign::Start => lo - port,
                        SnapAlign::End => lo + len - (port + plen),
                        _ => lo + len / 2.0 - (port + plen / 2.0),
                    };
                    (p, p)
                };
                let (min, max) = range[axis];
                (from, to) = (from.clamp(min, max.max(min)), to.clamp(min, max.max(min)));
                out[axis].push(Snap { lo: from, hi: to, stop: s.scroll_snap_stop == ScrollSnapStop::Always, node });
            }
        }
        out
    }

    /// La posicion en la que acaba un desplazamiento de `node` hacia `to`. Con `from` es un
    /// desplazamiento con direccion (rueda, teclas, `scrollBy`): pasa a la siguiente posicion en
    /// ese sentido. Recuerda a que elementos queda ajustado, para seguirlos si se mueven.
    pub fn snap_scroll(&mut self, node: NodeId, from: Option<(f32, f32)>, to: (f32, f32)) -> (f32, f32) {
        let m = self.scroll_metrics(node);
        let to = (to.0.clamp(m.min_left, m.max_left.max(m.min_left)), to.1.clamp(0.0, m.max_top.max(0.0)));
        let Some(c) = self.snap_container(self.geo(), node) else {
            return to;
        };
        let at = self.snap_positions(self.geo(), &c, &m, to);
        let from = from.map(|f| [f.0, f.1]);
        let mut out = [to.0, to.1];
        let mut held: Snapped = [None, None];
        for axis in 0..2 {
            if !c.on[axis] {
                continue;
            }
            let near = (!c.mandatory).then_some(c.port[axis].1 / 3.0);
            (out[axis], held[axis]) = choose(&at[axis], from.map(|f| f[axis]), out[axis], near);
        }
        if held == [None, None] {
            self.snapped.remove(&node);
        } else {
            self.snapped.insert(node, held);
        }
        (out[0], out[1])
    }

    /// Tras colocar de nuevo: cada contenedor sigue al elemento al que estaba ajustado y los
    /// `mandatory` quedan en una posicion de ajuste.
    pub(crate) fn resnap(&mut self) {
        let root = self.tree.root;
        let root_node = (root != NONE && self.tree.b(root).style.misc.scroll_snap_type.axis.is_some()).then(|| self.tree.b(root).node).flatten();
        let mut containers: Vec<(NodeId, u32)> = self
            .tree
            .snaps
            .iter()
            .filter_map(|&n| Some((n, self.tree.box_of(n)?)))
            .filter(|&(_, i)| {
                let b = self.tree.b(i);
                i != root && b.style.misc.scroll_snap_type.axis.is_some() && is_scroller(&b.style) && !b.is(OVERFLOW_TO_VIEWPORT)
            })
            .collect();
        containers.extend(root_node.map(|n| (n, root)));
        if containers.is_empty() {
            return;
        }
        // Una geometria de usar y tirar con cada contenedor y lo que tiene dentro: recolocar una
        // pagina con un carrusel no coloca la pagina entera para las consultas.
        let boxes: Vec<u32> = containers.iter().map(|c| c.1).collect();
        let g = Geometry::build(self, Some(&boxes), &boxes);
        for (node, _) in containers {
            let Some(c) = self.snap_container(&g, node) else { continue };
            let m = self.scroll_metrics_in(&g, node);
            let now = (m.left, m.top);
            let held = self.snapped.get(&node).copied().unwrap_or_default();
            if !c.mandatory && held == [None, None] {
                continue;
            }
            let at = self.snap_positions(&g, &c, &m, now);
            let mut out = [now.0, now.1];
            for axis in 0..2 {
                if !c.on[axis] {
                    continue;
                }
                let kept = held[axis].and_then(|n| at[axis].iter().find(|s| s.node == n));
                out[axis] = match kept {
                    Some(s) => out[axis].clamp(s.lo, s.hi),
                    None if c.mandatory => choose(&at[axis], None, out[axis], None).0,
                    None => out[axis],
                };
            }
            if (out[0], out[1]) != now {
                let x = out[0].clamp(m.min_left, m.max_left.max(m.min_left));
                self.put_scroll(node, (x, out[1].clamp(0.0, m.max_top.max(0.0))));
            }
        }
    }
}

/// Elige entre las posiciones de un eje: `from`, de donde sale un desplazamiento con direccion;
/// `to`, a donde iba; `near`, la distancia a la que ajusta `proximity`.
fn choose(at: &[Snap], from: Option<f32>, to: f32, near: Option<f32>) -> (f32, Option<NodeId>) {
    let from = from.filter(|f| (to - f).abs() > 0.5);
    let beyond = |p: f32| from.is_none_or(|f| (p - f) * (to - f).signum() > 0.5);
    if let Some(f) = from {
        // `scroll-snap-stop: always`: no se pasa de largo.
        let passed = |p: f32| beyond(p) && (p - to) * (to - f).signum() <= 0.0;
        let first = at.iter().filter(|s| s.stop).map(|s| (if to > f { s.lo } else { s.hi }, s.node)).filter(|(p, _)| passed(*p));
        if let Some((p, n)) = first.min_by(|a, b| (a.0 - f).abs().total_cmp(&(b.0 - f).abs())) {
            return (p, Some(n));
        }
    }
    if let Some(s) = at.iter().find(|s| s.hi > s.lo && to >= s.lo && to <= s.hi) {
        return (to, Some(s.node));
    }
    let ends = || at.iter().flat_map(|s| [(s.lo, s.node), (s.hi, s.node)]);
    let closest = |a: &(f32, NodeId), b: &(f32, NodeId)| (a.0 - to).abs().total_cmp(&(b.0 - to).abs()).then(a.0.total_cmp(&b.0));
    let best = ends().filter(|(p, _)| beyond(*p)).min_by(closest).or_else(|| ends().min_by(closest));
    match best {
        Some((p, n)) if near.is_none_or(|d| (p - to).abs() <= d) => (p, Some(n)),
        _ => (to, None),
    }
}
