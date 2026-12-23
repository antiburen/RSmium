//! Lo que la pintura le dice a `performance`: el primer pintado, lo que se pinta por primera vez
//! (para `largest-contentful-paint` y `element`) y las cajas que se mueven de sitio
//! (`layout-shift`). Sale de la lista de pintura de cada fotograma grabado; `rsm-webapi` hace las
//! entradas.
//!
//! Aproximaciones: solo se siguen las cajas que pintan algo (texto, imagenes, fondos y bordes),
//! el texto se junta por su bloque y en los saltos no se cuenta lo que esta transformado ni lo
//! que hay dentro de una caja desplazada.

use crate::images::Status;
use crate::view::View;
use rsm_css::values::Display;
use rsm_dom::{Document, NodeData, NodeId};
use rsm_layout::{Affine, PaintItem, PaintKind, Part, Rect};
use rsm_webapi::{PaintedContent, ShiftedBox};
use std::collections::{HashMap, HashSet};

/// Lo que se sigue como mucho en un fotograma; una pagina mayor queda medida a medias.
const MAX_TRACKED: usize = 20_000;
/// Cajas movidas que entran en el area de impacto; con mas se toma su envolvente.
const MAX_UNION: usize = 256;
/// Desde cuantos px CSS cuenta que una caja se haya movido.
const MOVED: f32 = 3.0;

/// Donde estaba una caja en el fotograma anterior.
#[derive(Clone, Copy)]
struct Seen {
    /// En las coordenadas del documento (o de la ventana si esta fija), para que desplazar no
    /// sea moverse.
    at: Rect,
    anchored: bool,
}

#[derive(Default)]
pub(crate) struct Watch {
    /// Fotogramas grabados y pasadas de layout ya mirados.
    records: u64,
    layout: u64,
    size: (f32, f32),
    painted: HashSet<NodeId>,
    any: bool,
    contentful: bool,
    boxes: HashMap<NodeId, Seen>,
}

/// Lo nuevo de un fotograma.
pub(crate) struct Report {
    /// Hubo (o ya habia) algo pintado y con contenido; solo si hay algo que contar.
    pub painted: Option<(bool, bool, Vec<PaintedContent>)>,
    pub shift: Option<(f64, Vec<ShiftedBox>)>,
}

/// El espacio de coordenadas abierto en la lista de pintura.
#[derive(Clone, Copy, Default)]
struct Space {
    /// No se mueve con el documento.
    anchored: bool,
    /// Lo que lleva de sus coordenadas a las de la ventana, si no son las mismas.
    transform: Option<Affine>,
}

/// Lo que ocupa una caja en este fotograma.
struct Now {
    /// En las coordenadas de la ventana.
    rect: Rect,
    anchored: bool,
}

fn union(a: Rect, b: Rect) -> Rect {
    let (x, y) = (a.x.min(b.x), a.y.min(b.y));
    Rect::new(x, y, a.right().max(b.right()) - x, a.bottom().max(b.bottom()) - y)
}

fn clip(r: Rect, w: f32, h: f32) -> Option<Rect> {
    let (x, y, right, bottom) = (r.x.max(0.0), r.y.max(0.0), r.right().min(w), r.bottom().min(h));
    (right > x && bottom > y).then(|| Rect::new(x, y, right - x, bottom - y))
}

fn area(r: Rect) -> f64 {
    f64::from(r.w) * f64::from(r.h)
}

/// Area que cubren los rectangulos, sin contar dos veces lo que se solapa.
fn union_area(rects: &[Rect]) -> f64 {
    if rects.len() > MAX_UNION {
        return rects.iter().copied().reduce(union).map_or(0.0, area);
    }
    let mut xs: Vec<f32> = rects.iter().flat_map(|r| [r.x, r.right()]).collect();
    xs.sort_by(f32::total_cmp);
    xs.dedup();
    let mut total = 0.0;
    for s in xs.windows(2) {
        let mut spans: Vec<(f32, f32)> = rects.iter().filter(|r| r.x <= s[0] && r.right() >= s[1]).map(|r| (r.y, r.bottom())).collect();
        spans.sort_by(|a, b| a.0.total_cmp(&b.0));
        let (mut covered, mut end) = (0.0, f32::MIN);
        for (top, bottom) in spans {
            covered += (bottom - top.max(end)).max(0.0);
            end = end.max(bottom);
        }
        total += f64::from(covered) * f64::from(s[1] - s[0]);
    }
    total
}

fn bits(r: Rect) -> [f64; 4] {
    [f64::from(r.x), f64::from(r.y), f64::from(r.w), f64::from(r.h)]
}

/// El bloque que contiene un texto.
fn block_of(view: &View, doc: &Document, text: NodeId) -> Option<NodeId> {
    let mut n = doc.get(text)?.parent()?;
    while view.styles.style(n).is_some_and(|s| s.layout.display == Display::Inline) {
        match doc.get(n)?.parent().filter(|p| doc.element(*p).is_some()) {
            Some(p) => n = p,
            None => break,
        }
    }
    doc.element(n).map(|_| n)
}

/// La imagen lista de una URL resuelta y su tamano natural.
fn ready_image(view: &View, key: &str) -> Option<(f64, f64)> {
    let (status, size) = view.shared.images.borrow().info(key)?;
    (status == Status::Ready).then(|| size.map_or((0.0, 0.0), |s| (f64::from(s.width.unwrap_or(0.0)), f64::from(s.height.unwrap_or(0.0)))))
}

/// Contenido de un elemento reemplazado: `None` si aun no tiene nada que ensenar. El segundo
/// dato es la imagen, que es lo que cuenta para LCP y `element`.
fn replaced(view: &View, doc: &Document, n: NodeId) -> Option<Option<(String, f64, f64)>> {
    match &*doc.element(n)?.name.as_str() {
        "img" | "input" | "video" | "object" | "embed" => {
            let (image, status, size) = view.shared.node_image(n)?;
            let size = size.unwrap_or_default();
            let (w, h) = (f64::from(size.width.unwrap_or(0.0)), f64::from(size.height.unwrap_or(0.0)));
            (status == Status::Ready).then(|| Some((image.key.to_string(), w, h)))
        }
        "canvas" => view.shared.canvases.borrow().contains_key(&n).then_some(None),
        "svg" => Some(None),
        _ => None,
    }
}

/// Algo con contenido que podria contarse.
struct Candidate {
    rect: Rect,
    image: Option<(String, f64, f64)>,
    /// Solo sirve para el primer pintado con contenido (un `svg` o un `canvas`).
    listed: bool,
    /// Los nodos de texto de un bloque.
    texts: Vec<NodeId>,
}

impl Watch {
    /// Mira el ultimo fotograma grabado; `None` si ya se miro.
    pub fn observe(&mut self, view: &View, doc: &Document) -> Option<Report> {
        if self.records == view.canvas.records {
            return None;
        }
        self.records = view.canvas.records;
        let px = view.env.px();
        let (vw, vh) = (view.env.width as f32 / px, view.env.height as f32 / px);
        let scroll = view.root_scroll(doc);
        // Sin layout nuevo nada se ha movido; un cambio de tamano de la ventana no es un salto.
        let relaid = self.layout != view.layout_passes;
        let resized = self.size != (vw, vh);
        (self.layout, self.size) = (view.layout_passes, (vw, vh));
        let root = doc.document_element();
        let body = root.and_then(|r| doc.children(r).find(|c| doc.element(*c).is_some_and(|e| e.is_html("body"))));

        let mut boxes: HashMap<NodeId, Now> = HashMap::new();
        let mut found: HashMap<NodeId, Candidate> = HashMap::new();
        let mut any = false;
        // Grupos abiertos y cuantos hay que saltarse por ser transparentes.
        let mut open: Vec<Space> = Vec::new();
        let mut hidden = 0usize;
        for i in view.layout.paint() {
            let opens = matches!(i.kind, PaintKind::PushTransform(_) | PaintKind::PushClip | PaintKind::PushLayer | PaintKind::PushAnchor(_));
            let closes = matches!(i.kind, PaintKind::PopTransform | PaintKind::PopClip | PaintKind::PopLayer | PaintKind::PopAnchor);
            if hidden > 0 {
                hidden = (hidden + usize::from(opens)) - usize::from(closes);
                continue;
            }
            if opens {
                if i.kind == PaintKind::PushLayer && view.layout.paint_style(i).is_some_and(|s| s.effects.opacity.0 <= 0.0) {
                    hidden = 1;
                } else {
                    let mut space = open.last().copied().unwrap_or_default();
                    match i.kind {
                        PaintKind::PushAnchor(_) => space.anchored = true,
                        PaintKind::PushTransform(m) => space.transform = Some(space.transform.map_or(m, |t| m.then_outer(t))),
                        _ => {}
                    }
                    open.push(space);
                }
                continue;
            }
            if closes {
                open.pop();
                continue;
            }
            any = true;
            if boxes.len() >= MAX_TRACKED || found.len() >= MAX_TRACKED {
                break;
            }
            self.item(view, doc, i, open.last().copied().unwrap_or_default(), (root, body), relaid.then_some(&mut boxes), &mut found);
        }

        let mut shift = None;
        if relaid {
            if !resized {
                // Lo que esta dentro de una caja desplazada no se cuenta: desplazar no es saltar.
                let scrolled = |n: NodeId| {
                    doc.ancestors(n).filter(|a| Some(*a) != root && Some(*a) != body && doc.element(*a).is_some()).any(|a| {
                        let m = view.layout.scroll_metrics(a);
                        m.left != 0.0 || m.top != 0.0
                    })
                };
                shift = self.shift(&boxes, scroll, (vw, vh), scrolled);
            }
            self.boxes = boxes
                .into_iter()
                .map(|(n, b)| {
                    let (dx, dy) = if b.anchored { (0.0, 0.0) } else { scroll };
                    (n, Seen { at: Rect::new(b.rect.x + dx, b.rect.y + dy, b.rect.w, b.rect.h), anchored: b.anchored })
                })
                .collect();
        }

        let mut contentful = false;
        let mut content = Vec::new();
        let mut largest: Option<PaintedContent> = None;
        for (n, c) in found {
            // Lo que queda fuera de la ventana (o reducido a nada) no se ha pintado.
            let Some(shown) = clip(c.rect, vw, vh) else { continue };
            contentful = true;
            // Ya anotados, los siguientes fotogramas no vuelven a buscar su bloque.
            self.painted.extend(c.texts.iter().copied().filter(|t| *t != n));
            if self.painted.contains(&n) || self.painted.len() >= MAX_TRACKED {
                continue;
            }
            self.painted.insert(n);
            if !c.listed {
                continue;
            }
            // Una imagen ampliada no cuenta por mas que sus propios pixeles.
            let size = c.image.as_ref().filter(|i| i.1 > 0.0 && i.2 > 0.0).map_or(area(shown), |i| area(shown).min(i.1 * i.2));
            let identifier = doc.attr(n, "elementtiming").map(str::to_string);
            let painted = PaintedContent { node: n, rect: bits(shown), size, identifier, image: c.image };
            if painted.identifier.is_some() {
                content.push(painted);
            } else if largest.as_ref().is_none_or(|l| l.size < painted.size) {
                largest = Some(painted);
            }
        }
        content.extend(largest);
        let news = (any && !self.any) || (contentful && !self.contentful) || !content.is_empty();
        self.any |= any;
        self.contentful |= contentful;
        Some(Report { painted: news.then_some((self.any, self.contentful, content)), shift })
    }

    #[allow(clippy::too_many_arguments)]
    fn item(
        &self,
        view: &View,
        doc: &Document,
        i: &PaintItem,
        space: Space,
        (root, body): (Option<NodeId>, Option<NodeId>),
        boxes: Option<&mut HashMap<NodeId, Now>>,
        found: &mut HashMap<NodeId, Candidate>,
    ) {
        if !matches!(i.kind, PaintKind::Text | PaintKind::Replaced | PaintKind::Box { .. }) || i.rect.w <= 0.0 || i.rect.h <= 0.0 {
            return;
        }
        let Some((n, part)) = view.layout.paint_source(i) else { return };
        if Some(n) == root || Some(n) == body {
            // Sus fondos son los de la pagina.
            if !matches!(i.kind, PaintKind::Text) {
                return;
            }
        }
        // Lo transformado no salta (su sitio en el layout no es el que se ve).
        if let Some(boxes) = boxes.filter(|_| space.transform.is_none() && matches!(part, Part::Element | Part::Text)) {
            let b = boxes.entry(n).or_insert(Now { rect: i.rect, anchored: space.anchored });
            b.rect = union(b.rect, i.rect);
        }
        let shown = space.transform.map_or(i.rect, |t| t.bounds(i.rect));
        let add = |found: &mut HashMap<NodeId, Candidate>, n: NodeId, image: Option<(String, f64, f64)>, listed: bool| {
            let c = found.entry(n).or_insert(Candidate { rect: shown, image, listed, texts: Vec::new() });
            c.rect = union(c.rect, shown);
        };
        match i.kind {
            PaintKind::Text if !self.painted.contains(&n) => {
                if matches!(doc.get(n).map(|d| &d.data), Some(NodeData::Text(t)) if t.trim().is_empty()) {
                    return;
                }
                // El contenido generado (`::before`) se cuenta en su elemento.
                let block = if part == Part::Text { block_of(view, doc, n) } else { Some(n) };
                if let Some(block) = block {
                    add(found, block, None, true);
                    if let Some(c) = found.get_mut(&block) {
                        c.texts.push(n);
                    }
                }
            }
            PaintKind::Replaced if part == Part::Element => {
                if let Some(image) = replaced(view, doc, n) {
                    let listed = image.is_some();
                    add(found, n, image, listed);
                }
            }
            PaintKind::Box { .. } if part == Part::Element && !self.painted.contains(&n) => {
                let Some(style) = view.layout.paint_style(i) else { return };
                let background = style.background.background_image.iter().find_map(|image| {
                    let key = view.shared.resolve(image.url()?)?;
                    let (w, h) = ready_image(view, &key)?;
                    Some((key.to_string(), w, h))
                });
                if background.is_some() {
                    add(found, n, background, true);
                }
            }
            _ => {}
        }
    }

    /// Puntuacion de lo que se movio respecto al fotograma anterior: que parte de la ventana
    /// ocupa (antes y despues) por cuanto se movio lo que mas.
    fn shift(
        &self,
        boxes: &HashMap<NodeId, Now>,
        scroll: (f32, f32),
        (vw, vh): (f32, f32),
        ignored: impl Fn(NodeId) -> bool,
    ) -> Option<(f64, Vec<ShiftedBox>)> {
        let mut impact = Vec::new();
        let mut moved = Vec::new();
        let mut distance = 0.0f32;
        for (n, now) in boxes {
            let Some(before) = self.boxes.get(n).filter(|b| b.anchored == now.anchored) else { continue };
            let (dx, dy) = if now.anchored { (0.0, 0.0) } else { scroll };
            let previous = Rect::new(before.at.x - dx, before.at.y - dy, before.at.w, before.at.h);
            let (mx, my) = ((now.rect.x - previous.x).abs(), (now.rect.y - previous.y).abs());
            if mx <= MOVED && my <= MOVED {
                continue;
            }
            let (was, is) = (clip(previous, vw, vh), clip(now.rect, vw, vh));
            if (was.is_none() && is.is_none()) || ignored(*n) {
                continue;
            }
            distance = distance.max(mx).max(my);
            impact.extend(was.into_iter().chain(is));
            let size = was.map_or(0.0, area) + is.map_or(0.0, area);
            moved.push((size, *n, was.map_or([0.0; 4], bits), is.map_or([0.0; 4], bits)));
        }
        let view = f64::from(vw) * f64::from(vh);
        if moved.is_empty() || view <= 0.0 {
            return None;
        }
        let value = (union_area(&impact) / view).min(1.0) * f64::from(distance / vw.max(vh)).min(1.0);
        moved.sort_by(|a, b| b.0.total_cmp(&a.0));
        let sources = moved.into_iter().take(5).map(|(_, n, previous, current)| ShiftedBox { node: Some(n), previous, current }).collect();
        (value > 0.0).then_some((value, sources))
    }
}
