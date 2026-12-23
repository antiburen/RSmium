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
/// Hasta donde, fuera de la ventana, se recuerda el sitio de las cajas (como el recorte de
/// pintado de Chrome). Una pagina muy larga no cuesta mas por tener mas cajas lejos.
const NEAR: f32 = 4000.0;

/// Una caja de la lista de pintura, tal como quedo en el ultimo layout.
#[derive(Clone, Copy)]
struct Piece {
    node: NodeId,
    /// En las coordenadas del documento (o de la ventana si esta fija), para que desplazar no
    /// sea moverse.
    at: Rect,
    anchored: bool,
}

/// De que depende que un fotograma pueda ensenar o mover algo.
#[derive(Clone, Copy, PartialEq)]
struct State {
    /// Cajas colocadas de nuevo: un cambio que solo es de pintura no coloca ninguna.
    layout: u64,
    style: u64,
    scrolls: u64,
    images: u64,
    canvases: usize,
    size: (f32, f32),
}

#[derive(Default)]
pub(crate) struct Watch {
    /// Fotogramas grabados ya mirados.
    records: u64,
    state: Option<State>,
    painted: HashSet<NodeId>,
    any: bool,
    contentful: bool,
    /// Las cajas del ultimo layout, en el orden de la lista.
    boxes: Vec<Piece>,
    /// El desplazamiento con el que se recogieron `boxes`.
    taken_at: (f32, f32),
    /// La memoria del layout anterior al anterior, para no pedirla en cada pasada.
    spare: Vec<Piece>,
    /// El usuario ya pulso o desplazo: no hay mas candidatos a `largest-contentful-paint`.
    pub settled: bool,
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

/// Lo que ocupa un nodo, juntando sus piezas.
#[derive(Clone, Copy)]
struct Whole {
    at: Rect,
    anchored: bool,
}

/// Las piezas de cada nodo (todos, o los de `only`).
fn gather(pieces: &[Piece], only: Option<&HashSet<NodeId>>) -> HashMap<NodeId, Whole> {
    let mut nodes: HashMap<NodeId, Whole> = HashMap::new();
    for p in pieces.iter().filter(|p| only.is_none_or(|o| o.contains(&p.node))) {
        let w = nodes.entry(p.node).or_insert(Whole { at: p.at, anchored: p.anchored });
        w.at = union(w.at, p.at);
    }
    nodes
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
    /// Mira el ultimo fotograma grabado; `None` si ya se miro o no puede traer nada nuevo.
    pub fn observe(&mut self, view: &View, doc: &Document) -> Option<Report> {
        if self.records == view.canvas.records {
            return None;
        }
        self.records = view.canvas.records;
        let px = view.env.px();
        let (vw, vh) = (view.env.width as f32 / px, view.env.height as f32 / px);
        let now = State {
            layout: view.boxes_laid_out,
            style: view.style_gen,
            scrolls: view.scrolls,
            images: view.shared.images.borrow().ready,
            canvases: view.shared.canvases.borrow().len(),
            size: (vw, vh),
        };
        // El cursor que parpadea o un video que avanza vuelven a grabar sin cambiar nada de esto.
        let before = self.state.replace(now);
        if before == Some(now) {
            return None;
        }
        // Sin layout nuevo nada se ha movido; un cambio de tamano de la ventana no es un salto.
        let relaid = before.is_none_or(|b| b.layout != now.layout);
        let resized = before.is_none_or(|b| b.size != now.size);
        let scroll = view.root_scroll(doc);
        // Las cajas se recogen tras cada layout, y tambien tras desplazar tanto que las guardadas
        // ya no cubren lo que se ve.
        let take = relaid || (scroll.0 - self.taken_at.0).abs() > NEAR / 2.0 || (scroll.1 - self.taken_at.1).abs() > NEAR / 2.0;
        let root = doc.document_element();
        let body = root.and_then(|r| doc.children(r).find(|c| doc.element(*c).is_some_and(|e| e.is_html("body"))));

        let mut boxes = std::mem::take(&mut self.spare);
        boxes.clear();
        let mut found: HashMap<NodeId, Candidate> = HashMap::new();
        let mut any = false;
        // Grupos abiertos y cuantos hay que saltarse por ser transparentes.
        let mut open: Vec<Space> = Vec::new();
        let mut hidden = 0usize;
        for i in view.layout.paint() {
            let opens = match i.kind {
                PaintKind::PushTransform(_) | PaintKind::PushClip | PaintKind::PushLayer | PaintKind::PushAnchor(_) => Some(true),
                PaintKind::PopTransform | PaintKind::PopClip | PaintKind::PopLayer | PaintKind::PopAnchor => Some(false),
                _ => None,
            };
            if hidden > 0 {
                match opens {
                    Some(true) => hidden += 1,
                    Some(false) => hidden -= 1,
                    None => {}
                }
                continue;
            }
            match opens {
                Some(true) => {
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
                Some(false) => {
                    open.pop();
                    continue;
                }
                None => {}
            }
            any = true;
            if !matches!(i.kind, PaintKind::Text | PaintKind::Replaced | PaintKind::Box { .. }) || i.rect.w <= 0.0 || i.rect.h <= 0.0 {
                continue;
            }
            let space = open.last().copied().unwrap_or_default();
            let shown = space.transform.map_or(i.rect, |t| t.bounds(i.rect));
            let visible = shown.right() > 0.0 && shown.bottom() > 0.0 && shown.x < vw && shown.y < vh;
            // Lo transformado no salta (su sitio en el layout no es el que se ve).
            let far = i.rect.right() < -NEAR || i.rect.bottom() < -NEAR || i.rect.x > vw + NEAR || i.rect.y > vh + NEAR;
            // Lejos solo se descarta lo que el desplazamiento puede traer: lo aparcado fuera (`left: -9999px`)
            // entra de un salto y ese salto cuenta.
            let parked = space.anchored || i.rect.right() + scroll.0 <= 0.0 || i.rect.bottom() + scroll.1 <= 0.0;
            let tracked = take && (!far || parked) && space.transform.is_none() && boxes.len() < MAX_TRACKED;
            if !visible && !tracked {
                continue;
            }
            let Some((n, part)) = view.layout.paint_source(i) else { continue };
            // Los fondos de la raiz y del `<body>` son los de la pagina.
            if (Some(n) == root || Some(n) == body) && !matches!(i.kind, PaintKind::Text) {
                continue;
            }
            if tracked && matches!(part, Part::Element | Part::Text) {
                let (dx, dy) = if space.anchored { (0.0, 0.0) } else { scroll };
                boxes.push(Piece { node: n, at: Rect::new(i.rect.x + dx, i.rect.y + dy, i.rect.w, i.rect.h), anchored: space.anchored });
            }
            // Lo que queda fuera de la ventana no se ha pintado todavia.
            if visible && !self.painted.contains(&n) && found.len() < MAX_TRACKED {
                self.content(view, doc, i, (n, part), shown, &mut found);
            }
        }

        let mut shift = None;
        if take {
            if relaid && !resized {
                // Lo que esta dentro de una caja desplazada no se cuenta: desplazar no es saltar.
                let scrolled = |n: NodeId| {
                    doc.ancestors(n).filter(|a| Some(*a) != root && Some(*a) != body && doc.element(*a).is_some()).any(|a| {
                        let m = view.layout.scroll_metrics(a);
                        m.left != 0.0 || m.top != 0.0
                    })
                };
                shift = self.shift(&boxes, scroll, (vw, vh), scrolled);
            }
            self.spare = std::mem::replace(&mut self.boxes, boxes);
            self.taken_at = scroll;
        } else {
            self.spare = boxes;
        }

        let mut contentful = false;
        let mut content = Vec::new();
        let mut largest: Option<PaintedContent> = None;
        for (n, c) in found {
            // Lo reducido a nada no se ha pintado.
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
            } else if !self.settled && largest.as_ref().is_none_or(|l| l.size < painted.size) {
                largest = Some(painted);
            }
        }
        content.extend(largest);
        let news = (any && !self.any) || (contentful && !self.contentful) || !content.is_empty();
        self.any |= any;
        self.contentful |= contentful;
        Some(Report { painted: news.then_some((self.any, self.contentful, content)), shift })
    }

    /// Si la pieza `i`, visible en `shown`, es contenido que aun no se habia pintado.
    fn content(&self, view: &View, doc: &Document, i: &PaintItem, (n, part): (NodeId, Part), shown: Rect, found: &mut HashMap<NodeId, Candidate>) {
        let add = |found: &mut HashMap<NodeId, Candidate>, n: NodeId, image: Option<(String, f64, f64)>, listed: bool| {
            let c = found.entry(n).or_insert(Candidate { rect: shown, image, listed, texts: Vec::new() });
            c.rect = union(c.rect, shown);
        };
        match i.kind {
            PaintKind::Text => {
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
            PaintKind::Box { .. } if part == Part::Element => {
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

    /// Puntuacion de lo que se movio respecto al layout anterior: que parte de la ventana
    /// ocupa (antes y despues) por cuanto se movio lo que mas.
    fn shift(&self, boxes: &[Piece], scroll: (f32, f32), (vw, vh): (f32, f32), ignored: impl Fn(NodeId) -> bool) -> Option<(f64, Vec<ShiftedBox>)> {
        // Lo corriente es que el layout deje todo donde estaba: se compara pieza a pieza y solo
        // se junta por nodos lo que no cuadra.
        let aligned = boxes.len() == self.boxes.len() && boxes.iter().zip(&self.boxes).all(|(a, b)| a.node == b.node);
        let only: Option<HashSet<NodeId>> = aligned.then(|| {
            boxes.iter().zip(&self.boxes).filter(|(a, b)| a.at.x != b.at.x || a.at.y != b.at.y || a.anchored != b.anchored).map(|(a, _)| a.node).collect()
        });
        if only.as_ref().is_some_and(HashSet::is_empty) {
            return None;
        }
        let old = gather(&self.boxes, only.as_ref());
        let mut impact = Vec::new();
        let mut moved = Vec::new();
        let mut distance = 0.0f32;
        for (n, now) in gather(boxes, only.as_ref()) {
            let Some(before) = old.get(&n).filter(|b| b.anchored == now.anchored) else { continue };
            let (mx, my) = ((now.at.x - before.at.x).abs(), (now.at.y - before.at.y).abs());
            if mx <= MOVED && my <= MOVED {
                continue;
            }
            let (dx, dy) = if now.anchored { (0.0, 0.0) } else { scroll };
            let back = |r: Rect| Rect::new(r.x - dx, r.y - dy, r.w, r.h);
            let (was, is) = (clip(back(before.at), vw, vh), clip(back(now.at), vw, vh));
            if (was.is_none() && is.is_none()) || ignored(n) {
                continue;
            }
            distance = distance.max(mx).max(my);
            impact.extend(was.into_iter().chain(is));
            let size = was.map_or(0.0, area) + is.map_or(0.0, area);
            moved.push((size, n, was.map_or([0.0; 4], bits), is.map_or([0.0; 4], bits)));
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
