//! Bordes de un `<frameset>`: se arrastran para repartir el espacio entre dos filas o columnas
//! de marcos, salvo si un marco de los dos lados lleva `noresize`. El tamano nuevo no cambia los
//! atributos: lo lleva el estilo del elemento, como los de un `<frameset>` (ver `rsm-css`).

use crate::host::Cursor;
use crate::page::Doc;
use rsm_css::FrameTrack;
use rsm_dom::{Document, NodeId};

/// Un borde agarrado: entre la pista `index` y la siguiente, de columnas o de filas.
#[derive(Clone, Debug)]
pub(crate) struct Gap {
    node: NodeId,
    cols: bool,
    index: usize,
    /// Tamano de cada pista al pulsar, en px CSS.
    sizes: Vec<f32>,
    width: u32,
    /// Posicion del puntero al pulsar.
    at: f32,
}

impl Gap {
    pub(crate) fn cursor(&self) -> Cursor {
        if self.cols { Cursor::ResizeEW } else { Cursor::ResizeNS }
    }
}

fn no_resize(doc: &Document, n: NodeId) -> bool {
    std::iter::once(n).chain(doc.descendants(n)).any(|d| doc.element(d).is_some_and(|e| e.is_html("frame") && e.attr("noresize").is_some()))
}

impl Doc {
    /// El borde de un `<frameset>` que hay en `(x, y)` (px CSS de la ventana), si se puede arrastrar.
    pub(crate) fn frameset_gap(&self, n: NodeId, x: f32, y: f32) -> Option<Gap> {
        let doc = self.dom.doc();
        let e = doc.element(n).filter(|e| e.is_html("frameset"))?;
        let count = |a: &str| e.attr(a).map_or(1, |l| rsm_css::frameset_tracks(l).len().max(1));
        let (rows, cols) = (count("rows"), count("cols"));
        let cells: Vec<(NodeId, rsm_layout::Rect)> = doc
            .children(n)
            .filter(|c| doc.element(*c).is_some_and(|e| e.is_html("frame") || e.is_html("frameset")))
            .take(rows * cols)
            .map(|c| Some((c, self.view.layout.bounding_client_rect(c)?)))
            .collect::<Option<_>>()?;
        if cells.len() < rows * cols {
            return None;
        }
        for vertical in [true, false] {
            let (tracks, step) = if vertical { (cols, 1) } else { (rows, cols) };
            // Inicio y fin de cada pista, medidos en las celdas de la primera fila o columna.
            let span: Vec<(f32, f32)> = (0..tracks).map(|i| cells[i * step].1).map(|r| if vertical { (r.x, r.x + r.w) } else { (r.y, r.y + r.h) }).collect();
            let at = if vertical { x } else { y };
            let Some(index) = (0..tracks.saturating_sub(1)).find(|i| at >= span[*i].1 && at < span[i + 1].0) else { continue };
            // Los marcos a los dos lados del borde: los de esas dos pistas.
            let side = |t: usize| (0..rows * cols).filter(move |c| if vertical { c % cols == t } else { c / cols == t });
            if side(index).chain(side(index + 1)).any(|c| no_resize(doc, cells[c].0)) {
                return None;
            }
            let width = (span[index + 1].0 - span[index].1).round() as u32;
            return Some(Gap { node: n, cols: vertical, index, sizes: span.iter().map(|s| s.1 - s.0).collect(), width, at });
        }
        None
    }

    /// Mueve el borde agarrado hasta `(x, y)`.
    pub(crate) fn frameset_drag(&mut self, g: &Gap, x: f32, y: f32) {
        let (a, b) = (g.sizes[g.index], g.sizes[g.index + 1]);
        let moved = ((if g.cols { x } else { y }) - g.at).clamp(-a, b);
        let mut sizes = g.sizes.clone();
        (sizes[g.index], sizes[g.index + 1]) = (a + moved, b - moved);
        let doc = self.dom.doc();
        let Some(e) = doc.element(g.node) else { return };
        let attr = if g.cols { "cols" } else { "rows" };
        let tracks = e.attr(attr).map(rsm_css::frameset_tracks).unwrap_or_default();
        let total: f32 = sizes.iter().sum::<f32>().max(1.0);
        // Cada pista conserva su clase: lo fijo sigue fijo y lo relativo se reparte igual al
        // cambiar el tamano de la ventana.
        let tracks: Vec<FrameTrack> = tracks
            .iter()
            .zip(&sizes)
            .map(|(t, s)| {
                let s = f64::from(*s);
                match t {
                    FrameTrack::Px(_) => FrameTrack::Px(s.round()),
                    FrameTrack::Percent(_) => FrameTrack::Percent(s * 100.0 / f64::from(total)),
                    FrameTrack::Relative(_) => FrameTrack::Relative(s),
                }
            })
            .collect();
        let prop = if g.cols { "grid-template-columns" } else { "grid-template-rows" };
        self.view.set_extra_hint(g.node, prop, rsm_css::frameset_template(&tracks, g.width));
    }
}
