//! `backface-visibility: hidden`: lo que se ve por detras no se pinta. La cara que se ve sale de
//! la matriz 3D acumulada dentro de su contexto 3D (CSS Transforms 2): la del elemento y, mientras
//! el padre conserve las tres dimensiones (`transform-style: preserve-3d`), las de los ancestros.

use crate::Layout;
use crate::classify::has_transform;
use crate::fragment::frag_flag;
use crate::paint::reference_box;
use crate::tree::NONE;
use rsm_css::ComputedStyle;
use rsm_css::values::*;

/// El elemento pasa a sus hijos las tres dimensiones. Lo que necesita componerlos en un grupo
/// plano (opacidad, filtros, recortes...) lo anula, como en Chrome.
fn preserves(st: &ComputedStyle, clips: bool) -> bool {
    let e = &st.effects;
    e.transform_style == TransformStyle::Preserve3d
        && !clips
        && e.opacity.0 >= 1.0
        && e.filter.is_empty()
        && e.backdrop_filter.is_empty()
        && e.mix_blend_mode == BlendMode::Normal
        && e.isolation != Isolation::Isolate
        && e.clip_path == ClipPath::None
        && !crate::masked(st)
}

fn translate(x: f32, y: f32) -> Matrix {
    let mut m = IDENTITY;
    (m[12], m[13]) = (x, y);
    m
}

/// `m` aplicada alrededor del punto (`x`, `y`).
fn around(m: &Matrix, x: f32, y: f32) -> Matrix {
    multiply(&multiply(&translate(x, y), m), &translate(-x, -y))
}

/// Se ve su cara de atras: la normal, transformada, apunta hacia dentro de la pantalla. Es el
/// signo de la componente (3, 3) de la inversa, como lo calcula Chrome: reflejar en 2D no vuelve
/// la cara.
fn turned(m: &Matrix) -> bool {
    let at = |r: usize, c: usize| m[c * 4 + r];
    let minor = |rows: [usize; 3], cols: [usize; 3]| {
        let v = |r: usize, c: usize| at(rows[r], cols[c]);
        v(0, 0) * (v(1, 1) * v(2, 2) - v(1, 2) * v(2, 1)) - v(0, 1) * (v(1, 0) * v(2, 2) - v(1, 2) * v(2, 0))
            + v(0, 2) * (v(1, 0) * v(2, 1) - v(1, 1) * v(2, 0))
    };
    let determinant: f32 = (0..4)
        .map(|c| {
            let cols = match c {
                0 => [1, 2, 3],
                1 => [0, 2, 3],
                2 => [0, 1, 3],
                _ => [0, 1, 2],
            };
            let sign = if c % 2 == 0 { 1.0 } else { -1.0 };
            sign * at(0, c) * minor([1, 2, 3], cols)
        })
        .sum();
    minor([0, 1, 3], [0, 1, 3]) * determinant < -1e-6
}

/// Lo que un fragmento hereda a sus hijos.
#[derive(Clone, Copy)]
struct State {
    /// Matriz acumulada en su contexto 3D.
    matrix: Matrix,
    preserves: bool,
    hidden: bool,
}

impl Layout {
    /// Por fragmento colocado, si no se pinta por mostrar su cara de atras. Vacio si nada lo pide.
    pub(crate) fn back_faces(&self) -> Vec<bool> {
        let g = self.geo();
        // Hay fragmentos sin caja propia (`NONE`).
        let style = |frag: u32| Some(self.store.get(frag).bx).filter(|bx| *bx != NONE).map(|bx| &*self.tree.b(bx).style);
        let asks = |p: &crate::query::Placed| style(p.frag).is_some_and(|st| st.effects.backface_visibility == BackfaceVisibility::Hidden);
        if !g.placed.iter().any(asks) {
            return Vec::new();
        }
        let top = State { matrix: IDENTITY, preserves: false, hidden: false };
        let mut states: Vec<State> = Vec::with_capacity(g.placed.len());
        // Los padres van antes que sus hijos.
        for (i, p) in g.placed.iter().enumerate() {
            let f = self.store.get(p.frag);
            let parent = states.get(p.parent as usize).copied().filter(|_| p.parent != NONE).unwrap_or(top);
            let Some(st) = style(p.frag) else {
                states.push(parent);
                continue;
            };
            if f.flags & (frag_flag::VIEWPORT | frag_flag::TABLE_GRID) != 0 {
                states.push(parent);
                continue;
            }
            let mut m = if parent.preserves { parent.matrix } else { IDENTITY };
            // La perspectiva del padre se aplica a sus hijos.
            if p.parent != NONE {
                let up = self.store.get(g.placed[p.parent as usize].frag);
                let e = style(g.placed[p.parent as usize].frag).map(|st| &st.effects);
                if let Some(e) = e
                    && let AutoLength::Length(d) = &e.perspective
                {
                    let mut lens = IDENTITY;
                    lens[11] = -1.0 / d.resolve(0.0).max(1.0);
                    let at = (e.perspective_origin.x.resolve(up.w), e.perspective_origin.y.resolve(up.h));
                    m = multiply(&m, &around(&lens, at.0, at.1));
                }
            }
            let at = self.offset(g, i as u32);
            m = multiply(&m, &translate(at.0, at.1));
            let e = &st.effects;
            let transformed = has_transform(st) || e.transform_style == TransformStyle::Preserve3d;
            if has_transform(st) {
                let r = reference_box(st, f);
                let mut local = IDENTITY;
                for op in [&e.translate.0, &e.rotate.0, &e.scale.0].into_iter().flatten() {
                    local = multiply(&local, &op.to_matrix(r.w, r.h));
                }
                local = multiply(&local, &e.transform.to_matrix(r.w, r.h));
                let o = (r.x + e.transform_origin.x.resolve(r.w), r.y + e.transform_origin.y.resolve(r.h));
                m = multiply(&m, &around(&local, o.0, o.1));
            }
            let back = e.backface_visibility == BackfaceVisibility::Hidden && turned(&m);
            // Dentro de un padre plano oculto no se ve nada. Sin transformacion propia se pinta
            // con su padre; con ella, en un contexto 3D, decide su propia cara.
            let hidden = (parent.hidden && !parent.preserves) || back || (!transformed && parent.hidden);
            let clips = self.overflow_of(f.bx) != (Overflow::Visible, Overflow::Visible);
            states.push(State { matrix: m, preserves: preserves(st, clips), hidden });
        }
        states.iter().map(|s| s.hidden).collect()
    }
}
