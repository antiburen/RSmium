//! De la lista de pintado del layout a la display list del rasterizador.
//!
//! Todo se emite en pixeles fisicos. Las cajas se ajustan a la rejilla de pixeles y las
//! transformaciones se aplican encima, como hacen los demas navegadores.
//!
//! No soportado: `mask-image` de un `<mask>` de otro archivo y lineas `dashed`/`dotted`
//! ajustadas a las esquinas.

pub(crate) mod blankframe;
mod border_image;
mod boxes;
mod gradient;
mod text;

pub(crate) use text::draw_run;

use crate::compose::{Composer, Composition, Frame, ScrollOrder, Space};
use crate::controls;
use crate::display::{Recorded, Recorder};
use crate::forms::Kind;
use crate::images::Status;
use crate::limits::LIST_BUDGET;
use crate::mediaui;
use crate::svg;
use crate::util;
use crate::view::View;
use boxes::{inner_radii, outer_radii};
use rsm_css::values::*;
use rsm_css::{ComputedStyle, VisitedColors};
use rsm_dom::{Document, Namespace, NodeId};
use rsm_gfx::{BlendMode, Color, DisplayList, FillRule, Filter, IRect, Image as Bitmap, ImageQuality, Path, Point, Radii, Rect, Transform};
use rsm_layout::{Affine, Anchor, MAX_LEN, PaintItem, PaintKind, Part};
use std::collections::{BTreeMap, HashMap};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Lado maximo de las coordenadas que se envian al rasterizador.
const FAR: f32 = 1e6;

/// `<svg>` convertido: generacion de estilos, version del documento, tamano y lista.
type Vector = (u64, u64, (u32, u32), Arc<DisplayList>);
/// Imagen de origen (para saber que sigue viva) y la que se obtuvo de ella.
type Derived = (Arc<Bitmap>, Arc<Bitmap>);

/// Viewports que abarca la lista por encima y por debajo de lo visible, para que el
/// compositor pueda desplazar sin esperar a la pagina.
const OVERSCAN: f32 = 1.5;
/// Se vuelve a grabar cuando quedan menos viewports por delante.
const REFILL: f32 = 0.6;

/// Ultimo fotograma y caches de pintura.
#[derive(Default)]
pub(crate) struct Canvas {
    /// Hay que volver a generar la lista.
    pub stale: bool,
    pub frame: Option<Arc<Frame>>,
    /// Desplazamiento que el compositor aun no conoce, y el numero de la ultima orden.
    pub order: Option<ScrollOrder>,
    pub serial: u32,
    /// Fotogramas grabados.
    pub records: u64,
    /// Fotograma ya entregado al compositor.
    handed: bool,
    /// Parte de [`OVERSCAN`] que se usa: baja si la lista grabada ocupa demasiado.
    shrink: u8,
    /// Compositor propio, cuando el anfitrion no tiene uno.
    local: Composer,
    ready: Option<Composition>,
    /// `<svg>` del documento ya convertidos: (generacion de estilos, version del documento).
    vectors: HashMap<NodeId, Vector>,
    /// Mosaicos de imagenes de fondo pequenas.
    pub(self) tiles: HashMap<(usize, u32, u32), Derived>,
}

impl Canvas {
    /// Los pixeles anteriores ya no valen.
    pub fn forget(&mut self) {
        self.local.forget();
        self.stale = true;
    }

    /// Los `<svg>` ya convertidos no valen: ha llegado algo que citan.
    pub fn forget_vectors(&mut self) {
        self.vectors.clear();
        self.stale = true;
    }

    /// El desplazamiento lo decidio la pagina: el compositor debe adoptarlo.
    pub fn order(&mut self, to: (f32, f32), glide: Option<Duration>) {
        self.serial = self.serial.wrapping_add(1);
        self.order = Some(ScrollOrder { serial: self.serial, to, glide, by: None });
    }

    /// Avance animado de `by`, que acabaria en `to` segun lo que sabe la pagina.
    pub fn order_by(&mut self, to: (f32, f32), by: (f32, f32), glide: Duration) {
        let by = match &self.order {
            // Una orden fija que aun no ha salido manda: se le suma el avance.
            Some(ScrollOrder { to: t, by: None, .. }) => return self.order((t.0 + by.0, t.1 + by.1), Some(glide)),
            Some(ScrollOrder { by: Some(b), .. }) => (b.0 + by.0, b.1 + by.1),
            None => by,
        };
        self.order(to, Some(glide));
        if let Some(o) = &mut self.order {
            o.by = Some(by);
        }
    }

    pub fn memory(&self) -> usize {
        let vectors: usize = self.vectors.values().map(|v| v.3.bytes()).sum();
        let tiles: usize = self.tiles.values().map(|t| t.1.bytes()).sum();
        vectors + tiles + self.frame.as_ref().map_or(0, |f| f.memory())
    }
}

/// Resaltados por nodo de texto: rectangulos en px CSS del viewport y sus colores.
type Highlights = HashMap<NodeId, Vec<(rsm_layout::Rect, Color)>>;

pub(crate) struct Painter<'a> {
    pub v: &'a View,
    pub doc: &'a Document,
    pub rec: Recorder,
    /// Pixeles fisicos por px CSS.
    pub s: f32,
    pub now: Instant,
    canvas: Canvas,
    highlights: Highlights,
    /// Imagenes de los estilos que aun no se han pedido.
    missing: Vec<Rc<str>>,
    /// Cajas con `background-clip: text` por su nodo: sus letras, en pixeles.
    hidden_fonts: HashMap<*const rsm_css::Font, bool>,
    decorations: HashMap<NodeId, Rc<[text::Decoration]>>,
    /// Capas abiertas cuyos pixeles pasan por un filtro.
    filtered: usize,
}

impl View {
    /// Genera la lista si hace falta y devuelve las zonas que cambian respecto a lo entregado.
    /// `None`: hay que repintar todo. Con un compositor fuera, las zonas las decide el: solo se
    /// avisa de que hay algo nuevo.
    pub fn frame(&mut self, doc: &Document, now: Instant) -> Option<Vec<IRect>> {
        if self.canvas.stale || self.canvas.frame.is_none() {
            self.record(doc, now);
        }
        let c = &mut self.canvas;
        if self.env.composited {
            return if c.handed && c.order.is_none() { Some(Vec::new()) } else { None };
        }
        let fresh = !c.local.has_shown();
        if let Some(f) = &c.frame {
            // Sin compositor, el desplazamiento es siempre el de la pagina.
            let serial = c.local.position().1.wrapping_add(1);
            c.local.commit(f.clone(), Some(ScrollOrder { serial, to: f.scroll, glide: None, by: None }), now);
        }
        if let Some(n) = c.local.compose() {
            match &mut c.ready {
                // Lo preparado y no entregado se acumula.
                Some(p) => p.merge(n),
                None => c.ready = Some(n),
            }
        }
        if fresh {
            return None;
        }
        Some(c.ready.as_ref().map_or(Vec::new(), |r| r.damage.clone()))
    }

    /// Lista para rasterizar y desplazamiento previo. A partir de aqui se da por mostrada.
    pub fn present(&mut self, doc: &Document, now: Instant) -> (Arc<DisplayList>, Option<(i32, i32, IRect)>) {
        self.frame(doc, now);
        let c = &mut self.canvas;
        let scroll = c.ready.take().and_then(|r| r.scroll);
        (c.frame.as_ref().map(|f| f.list.clone()).unwrap_or_default(), scroll)
    }

    /// Lo que el compositor aun no tiene: el fotograma, si cambio, y la orden de desplazamiento.
    pub fn hand_over(&mut self, doc: &Document, now: Instant) -> (Option<Arc<Frame>>, Option<ScrollOrder>) {
        if self.canvas.stale || self.canvas.frame.is_none() {
            self.record(doc, now);
        }
        let c = &mut self.canvas;
        let frame = if std::mem::replace(&mut c.handed, true) { None } else { c.frame.clone() };
        (frame, c.order.take())
    }

    /// El compositor desplazo el documento por su cuenta.
    pub fn follow(&mut self, doc: &Document, to: (f32, f32), serial: u32) -> bool {
        let Some(root) = doc.document_element() else { return false };
        if serial != self.canvas.serial {
            return false;
        }
        let s = self.env.px();
        let was = self.root_scroll(doc);
        let at = self.layout.set_scroll(root, to.0 / s, to.1 / s);
        self.scrolls += 1;
        self.scroll_gesture |= at != was;
        let margin = REFILL * self.env.height as f32;
        if self.canvas.frame.as_ref().is_none_or(|f| f.rigid || !f.covers(to, margin)) {
            self.canvas.stale = true;
        }
        at != was
    }

    fn record(&mut self, doc: &Document, now: Instant) {
        let mut canvas = std::mem::take(&mut self.canvas);
        let (w, h) = (self.env.width as f32, self.env.height as f32);
        self.shared.images.borrow_mut().begin_frame();
        let background = self.backdrop(doc);
        let highlights = self.highlights(doc);
        let s = self.env.px();
        let root = doc.document_element();
        let m = root.map(|r| self.layout.scroll_metrics(r)).unwrap_or_default();
        canvas.vectors.retain(|n, _| doc.get(*n).is_some());
        let port = Rect::new(0.0, 0.0, w, h);
        let view = if self.env.composited {
            // Solo crece en los ejes que se desplazan, y nada mas que hasta donde se llega.
            let k = OVERSCAN / f32::from(1u8 << canvas.shrink.min(3));
            let (x, y) = (w * k / 3.0, (h * k).round());
            let reach = |v: f32, max: f32| v.max(0.0).min(max.max(0.0)).ceil();
            let (l, r) = (reach((m.left - m.min_left) * s, x), reach((m.max_left - m.left) * s, x));
            Rect::from_ltrb(-l, -reach(m.top * s, y), w + r, h + reach((m.max_top - m.top) * s, y))
        } else {
            port
        };
        let mut p = Painter {
            v: self,
            doc,
            rec: Recorder::new(view, port, background),
            s,
            now,
            canvas: std::mem::take(&mut canvas),
            highlights,
            missing: Vec::new(),
            hidden_fonts: HashMap::new(),
            decorations: HashMap::new(),
            filtered: 0,
        };
        p.run();
        let Painter { rec, canvas: c, missing, .. } = p;
        canvas = c;
        let Recorded { list, marks, slots, spaces, moves, rigid, videos } = rec.finish();
        self.shared.images.borrow_mut().end_frame();
        missing.iter().for_each(|k| self.request_image(k));
        let client = root.map(|r| self.layout.client_rect(r)).unwrap_or_default();
        let frame = Frame {
            list,
            width: self.env.width,
            height: self.env.height,
            marks,
            slots,
            spaces,
            moves,
            scroll: (m.left * s, m.top * s),
            range: [(m.min_left * s, (m.max_left * s).floor()), (0.0, (m.max_top * s).floor())],
            area: IRect::new(0, 0, ((client.w * s).round() as i32).min(w as i32), ((client.h * s).round() as i32).min(h as i32)),
            cover: view.round_out(),
            rigid: rigid || !self.ui.fullscreen.is_empty(),
            own_wheel: if self.env.composited { self.own_wheel() } else { Vec::new() },
            scale: s,
            reduced_motion: self.env.reduced_motion,
            videos,
        };
        // Presupuesto en bytes: una pagina muy densa se graba con menos margen.
        let bytes = frame.memory();
        if bytes > LIST_BUDGET {
            canvas.shrink = (canvas.shrink + 1).min(3);
        } else if bytes < LIST_BUDGET / 4 {
            canvas.shrink = canvas.shrink.saturating_sub(1);
        }
        (canvas.frame, canvas.stale, canvas.handed) = (Some(Arc::new(frame)), false, false);
        canvas.records += 1;
        self.canvas = canvas;
    }

    /// Color del lienzo sin fondo propio.
    fn backdrop(&self, doc: &Document) -> Color {
        let root = doc.document_element().and_then(|r| self.styles.style(r));
        if self.env.subframe {
            // Un marco sin fondo propio deja ver el documento que lo contiene.
            return Color::TRANSPARENT;
        }
        if root.is_some_and(|s| s.inherited.color_scheme.use_dark(self.env.dark)) { Color::rgb(18, 18, 18) } else { Color::WHITE }
    }

    /// Zonas de texto seleccionadas y coincidencias de busqueda.
    fn highlights(&self, doc: &Document) -> Highlights {
        let mut out: Highlights = HashMap::new();
        for (m, active) in self.find.marks() {
            let c = if active { Color::rgb(255, 150, 50) } else { Color::rgb(255, 255, 0) };
            for (n, r) in m {
                let v = self.layout.range_rects(*n, r.clone());
                out.entry(*n).or_default().extend(v.into_iter().map(|r| (r, c)));
            }
        }
        if let Some(s) = &self.selection {
            let c = controls::selection_color(self.ui.window_focus);
            for (n, r) in s.ranges(doc) {
                let parent = doc.get(n).and_then(|x| x.parent());
                let own = parent.and_then(|p| self.styles.pseudo_style(p, rsm_css::PseudoElement::Selection));
                let c = own.map(|s| util::color(s.resolve_color(&s.background.background_color))).filter(|c| c.a > 0).unwrap_or(c);
                let v = self.layout.range_rects(n, r);
                out.entry(n).or_default().extend(v.into_iter().map(|r| (r, c)));
            }
        }
        out
    }
}

impl<'a> Painter<'a> {
    /// Rectangulo en pixeles fisicos ajustado a la rejilla.
    pub fn snap(&self, r: rsm_layout::Rect) -> Rect {
        let f = |v: f32| (v * self.s).clamp(-FAR, FAR).round();
        Rect::from_ltrb(f(r.x), f(r.y), f(r.right()), f(r.bottom()))
    }

    /// Como [`Self::snap`], sin ajustar.
    pub fn scaled(&self, r: rsm_layout::Rect) -> Rect {
        let f = |v: f32| (v * self.s).clamp(-FAR, FAR);
        Rect::from_ltrb(f(r.x), f(r.y), f(r.right()), f(r.bottom()))
    }

    /// Grosor de un borde en pixeles enteros, de al menos uno.
    pub fn line(&self, w: f32) -> f32 {
        if w <= 0.0 { 0.0 } else { (w * self.s + 0.01).floor().max(1.0) }
    }

    fn matrix(&self, m: &Affine) -> Transform {
        Transform::new(m.a, m.b, m.c, m.d, m.e * self.s, m.f * self.s)
    }

    /// Colores de enlace visitado del elemento. Solo se usan para pintar.
    pub fn visited(&self, n: NodeId) -> Option<VisitedColors> {
        // Dentro de un filtro, como si no se hubiera visitado: lo que tarda el filtro no debe poder
        // decir de que color era.
        if self.filtered > 0 || self.v.ui.visited.is_empty() { None } else { self.v.styles.visited_colors(n) }
    }

    fn run(&mut self) {
        let v = self.v;
        // Los grupos abiertos que no se emitieron por quedar fuera.
        let mut skipped = 0usize;
        // De cada grupo abierto: el elemento con mascara del que es, y si pasa por un filtro.
        let mut masks: Vec<(Option<&PaintItem>, bool)> = Vec::new();
        for (at, i) in v.layout.paint().iter().enumerate() {
            let opens = matches!(i.kind, PaintKind::PushTransform(_) | PaintKind::PushClip | PaintKind::PushLayer | PaintKind::PushAnchor(_));
            let closes = matches!(i.kind, PaintKind::PopTransform | PaintKind::PopClip | PaintKind::PopLayer | PaintKind::PopAnchor);
            if skipped > 0 {
                skipped = (skipped + usize::from(opens)) - usize::from(closes);
                continue;
            }
            if closes {
                let (mask, filtered) = masks.pop().unwrap_or_default();
                if let Some(m) = mask
                    && let Some(st) = v.layout.paint_style(m)
                {
                    self.mask(st, m.rect, v.layout.paint_source(m).map(|s| s.0));
                }
                self.filtered -= usize::from(filtered);
                self.rec.pop();
                continue;
            }
            if opens {
                if self.open(i) {
                    let layer = v.layout.paint_style(i).filter(|_| i.kind == PaintKind::PushLayer);
                    let own = layer.is_some_and(|st| rsm_layout::masked(st) && !mask_is_clip(st));
                    let filtered = layer.is_some_and(|st| !st.effects.filter.is_empty() || !st.effects.backdrop_filter.is_empty());
                    self.filtered += usize::from(filtered);
                    masks.push((own.then_some(i), filtered));
                } else {
                    skipped = 1;
                }
                continue;
            }
            self.item(i, at);
        }
        self.rec.pop_to(0);
        controls::paint_overlays(self);
    }

    /// Abre un recorte, transformacion o capa. `false` si nada de dentro puede verse.
    fn open(&mut self, i: &PaintItem) -> bool {
        match i.kind {
            PaintKind::PushTransform(m) => {
                if m.a * m.d - m.b * m.c == 0.0 {
                    return false;
                }
                self.rec.push_transform(self.matrix(&m));
                true
            }
            PaintKind::PushClip => {
                let Some(st) = self.v.layout.paint_style(i) else { return false };
                let r = self.snap(i.rect);
                let open = i.rect.w > MAX_LEN || i.rect.h > MAX_LEN;
                let radii = if open { Radii::default() } else { inner_radii(st, i.rect, self.s) };
                // Un campo de texto recorta su contenido por su cuenta.
                if !self.rec.visible(&r) {
                    return false;
                }
                self.rec.push_clip(r, radii);
                true
            }
            PaintKind::PushLayer => {
                let Some(st) = self.v.layout.paint_style(i) else { return false };
                self.layer(st, i.rect)
            }
            PaintKind::PushAnchor(a) => {
                let space = match a {
                    Anchor::Fixed => Space::Fixed,
                    Anchor::Sticky(s) => Space::Sticky(s, self.s),
                    Anchor::Complex => {
                        self.rec.rigid = true;
                        Space::Fixed
                    }
                };
                self.rec.push_space(space);
                true
            }
            _ => true,
        }
    }

    fn layer(&mut self, st: &ComputedStyle, r: rsm_layout::Rect) -> bool {
        let e = &st.effects;
        if e.opacity.0 <= 0.0 {
            return false;
        }
        let convert = |list: &[FilterOp], k: f32| {
            let mut filters = Vec::new();
            for f in list.iter().take(32) {
                filters.push(match f {
                    FilterOp::Blur(v) => Filter::Blur(v * k),
                    FilterOp::Brightness(v) => Filter::Brightness(*v),
                    FilterOp::Contrast(v) => Filter::Contrast(*v),
                    FilterOp::Grayscale(v) => Filter::Grayscale(*v),
                    FilterOp::HueRotate(v) => Filter::HueRotate(*v),
                    FilterOp::Invert(v) => Filter::Invert(*v),
                    FilterOp::Opacity(v) => Filter::Opacity(*v),
                    FilterOp::Saturate(v) => Filter::Saturate(*v),
                    FilterOp::Sepia(v) => Filter::Sepia(*v),
                    FilterOp::DropShadow(d) => {
                        Filter::DropShadow { offset: Point::new(d.x * k, d.y * k), blur: d.blur * k / 2.0, color: util::color(st.resolve_color(&d.color)) }
                    }
                    FilterOp::Url(_) => continue,
                });
            }
            filters
        };
        if mask_is_clip(st) {
            // Sin capa: un video dentro puede seguir componiendose debajo de la pagina.
            let q = self.snap(r);
            self.rec.push_clip(q, outer_radii(st, r, self.s));
            return true;
        }
        // Con un `url()`, cada filtro va en su capa, por dentro de la de la opacidad.
        let referenced = e.filter.iter().any(|f| matches!(f, FilterOp::Url(_)));
        let (filters, stages) = if referenced {
            let shaper = self.v.shared.shaper();
            let at = self.scaled(r);
            let to_device = Transform::translate(at.x, at.y).pre(&Transform::scale(self.s, self.s));
            let styles = Some((&self.v.styles, &self.v.svg_hidden.1));
            let size = (r.w, r.h);
            let stages = svg::stages(
                &e.filter,
                // En las unidades del elemento; se escalan abajo.
                |f| convert(std::slice::from_ref(f), 1.0).pop(),
                |id| match svg::html_filter(self.doc, styles, &shaper, id, size) {
                    svg::Reference::Graph(g) => svg::Reference::Graph(g.mapped(&to_device)),
                    other => other,
                },
            );
            let Some(stages) = stages else { return false };
            (Vec::new(), stages)
        } else {
            (convert(&e.filter, self.s), Vec::new())
        };
        let behind = convert(&e.backdrop_filter, self.s);
        if !behind.is_empty() {
            let q = self.snap(r);
            self.rec.backdrop(q, outer_radii(st, r, self.s), behind);
        }
        let blend = blend_mode(e.mix_blend_mode);
        let shown = rsm_layout::clip_rect(st, r);
        if shown.is_some_and(|c| c.w <= 0.0 || c.h <= 0.0) {
            return false;
        }
        let clip = match &e.clip_path {
            ClipPath::Shape(s, reference) => Some(self.shape(s, st, r, *reference)),
            // El rectangulo de `clip`, como un trazado mas.
            _ => shown.map(|c| (Path::rect(self.snap(c)), FillRule::NonZero)),
        };
        // Una capa se cierra con un solo `pop`: el recorte va dentro de una capa neutra.
        let group =
            e.opacity.0 < 1.0 || blend != BlendMode::Normal || !filters.is_empty() || referenced || e.isolation == Isolation::Isolate || rsm_layout::masked(st);
        match (clip, group) {
            (Some((p, rule)), false) => self.rec.push_clip_path(p, rule),
            (Some((p, rule)), true) => {
                self.rec.push_layer(e.opacity.0, blend, filters);
                self.rec.push_clip_path(p, rule);
                self.rec.join();
            }
            (None, _) => self.rec.push_layer(e.opacity.0, blend, filters),
        }
        // La capa de fuera es la del ultimo filtro que se aplica; un solo `pop` las cierra todas.
        for stage in stages.into_iter().rev() {
            match stage {
                svg::Stage::Graph(g) => {
                    let at = self.scaled(r);
                    self.rec.push_filter(g, at);
                }
                svg::Stage::Functions(f) => {
                    // Las funciones van en px: se escalan aqui.
                    let f = f.into_iter().map(|f| match f {
                        Filter::Blur(v) => Filter::Blur(v * self.s),
                        Filter::DropShadow { offset, blur, color } => {
                            Filter::DropShadow { offset: Point::new(offset.x * self.s, offset.y * self.s), blur: blur * self.s, color }
                        }
                        other => other,
                    });
                    self.rec.push_layer(1.0, BlendMode::Normal, f.collect());
                }
            }
            self.rec.join();
        }
        true
    }

    /// Trazado de un `clip-path` sobre la caja de borde `r`.
    fn shape(&self, s: &BasicShape, st: &ComputedStyle, r: rsm_layout::Rect, reference: BgBox) -> (Path, FillRule) {
        let r = self.scaled(boxes::reference_box(st, r, reference));
        let k = self.s;
        // Los porcentajes ya salen en pixeles; las longitudes hay que escalarlas.
        let len = |l: &rsm_css::LengthPercentage, base: f32| l.resolve(base / k) * k;
        let at = |p: &rsm_css::values::Point| Point::new(r.x + len(&p.x, r.w), r.y + len(&p.y, r.h));
        match s {
            BasicShape::Inset { sides, radii } => {
                let (t, rt, b, l) = (len(&sides[0], r.h), len(&sides[1], r.w), len(&sides[2], r.h), len(&sides[3], r.w));
                let q = Rect::new(r.x + l, r.y + t, (r.w - l - rt).max(0.0), (r.h - t - b).max(0.0));
                let radii = radii.as_ref().map_or(Radii::default(), |c| Radii([0, 1, 2, 3].map(|i| (len(&c[i].x, r.w).max(0.0), len(&c[i].y, r.h).max(0.0)))));
                (Path::rounded_rect(q, radii.normalized(&q)), FillRule::NonZero)
            }
            BasicShape::Circle { radius, at: c } => {
                let c = at(c);
                let d = [(c.x - r.x).abs(), (r.right() - c.x).abs(), (c.y - r.y).abs(), (r.bottom() - c.y).abs()];
                let rad = match radius {
                    ShapeRadius::Length(l) => len(l, (r.w * r.w + r.h * r.h).sqrt() / std::f32::consts::SQRT_2),
                    ShapeRadius::Extent(Extent::FarthestSide) => d.into_iter().fold(0.0, f32::max),
                    ShapeRadius::Extent(_) => d.into_iter().fold(f32::MAX, f32::min),
                };
                (Path::ellipse(c, rad, rad), FillRule::NonZero)
            }
            BasicShape::Ellipse { x, y, at: c } => {
                let c = at(c);
                let one = |s: &ShapeRadius, a: f32, b: f32, base: f32| match s {
                    ShapeRadius::Length(l) => len(l, base),
                    ShapeRadius::Extent(Extent::FarthestSide) => a.max(b),
                    ShapeRadius::Extent(_) => a.min(b),
                };
                let rx = one(x, (c.x - r.x).abs(), (r.right() - c.x).abs(), r.w);
                let ry = one(y, (c.y - r.y).abs(), (r.bottom() - c.y).abs(), r.h);
                (Path::ellipse(c, rx, ry), FillRule::NonZero)
            }
            BasicShape::Polygon { evenodd, points } => {
                let mut p = Path::new();
                for (i, (x, y)) in points.iter().enumerate() {
                    let (x, y) = (r.x + len(x, r.w), r.y + len(y, r.h));
                    if i == 0 {
                        p.move_to(x, y);
                    } else {
                        p.line_to(x, y);
                    }
                }
                p.close();
                (p, if *evenodd { FillRule::EvenOdd } else { FillRule::NonZero })
            }
        }
    }

    fn item(&mut self, i: &PaintItem, at: usize) {
        let l = &self.v.layout;
        let Some(st) = l.paint_style(i) else { return };
        match i.kind {
            PaintKind::Canvas => self.canvas_background(st, i),
            PaintKind::Box { on_canvas } => {
                let r = self.snap(i.rect);
                if !self.rec.visible(&self.reach(st, r)) {
                    return;
                }
                let node = l.paint_source(i);
                let control = node.filter(|(_, p)| *p == Part::Element).and_then(|(n, _)| Some((n, self.v.shared.forms.borrow().kind(n)?)));
                if let Some((n, k)) = control
                    && controls::paint_box(self, n, k, st, r)
                {
                    return;
                }
                let clip_text = st.background.background_clip.contains(&BgBox::Text);
                let letters = clip_text.then(|| self.letters(at));
                self.decorate(st, i.rect, node.map(|n| n.0), (true, true), on_canvas, letters);
            }
            PaintKind::InlineBox { open, close } => {
                let r = self.snap(i.rect);
                if self.rec.visible(&self.reach(st, r)) {
                    let clip_text = st.background.background_clip.contains(&BgBox::Text);
                    let letters = clip_text.then(|| self.letters(at));
                    self.decorate(st, i.rect, l.paint_source(i).map(|n| n.0), (open, close), false, letters);
                    // El layout solo anuncia los contornos de las cajas de bloque.
                    self.outline(i, st);
                }
            }
            PaintKind::Text => self.text(i, st),
            PaintKind::Extra { hyphen } => self.extra(i, st, hyphen),
            PaintKind::Replaced => {
                if self.rec.visible(&self.scaled(i.rect)) {
                    self.replaced(i, st);
                }
            }
            PaintKind::Symbol => self.symbol(i, st),
            PaintKind::CollapsedBorders => {
                if self.rec.visible(&self.snap(i.rect).inflate(16.0, 16.0)) {
                    self.collapsed(i);
                }
            }
            PaintKind::ColumnRules => {
                let c = util::color(st.resolve_color(&st.misc.column_rule_color));
                if !matches!(st.misc.column_rule_style, BorderStyle::None | BorderStyle::Hidden) {
                    for r in l.column_rules(i) {
                        let mut q = self.snap(r);
                        q.w = self.line(r.w);
                        self.rec.rect(q, c);
                    }
                }
            }
            PaintKind::Scrollbars => {
                if let Some((n, _)) = l.paint_source(i) {
                    controls::paint_scrollbars(self, n, i.rect, st);
                }
            }
            PaintKind::Outline => self.outline(i, st),
            _ => {}
        }
    }

    /// Lo que ocupa una caja con sus sombras.
    fn reach(&self, st: &ComputedStyle, r: Rect) -> Rect {
        let o = border_image::outsets(st).map(|v| v * self.s);
        let mut out = r.union(&Rect::new(r.x - o[3], r.y - o[0], r.w + o[1] + o[3], r.h + o[0] + o[2]));
        for s in st.effects.box_shadow.iter().filter(|s| !s.inset) {
            let e = (s.blur * 1.5 + s.spread.max(0.0) + 1.0) * self.s;
            out = out.union(&r.translate(s.x * self.s, s.y * self.s).inflate(e, e));
        }
        out
    }

    /// Contorno de las letras que pinta la caja que empieza en la posicion `at` de la lista.
    fn letters(&self, at: usize) -> Path {
        let l = &self.v.layout;
        let items = l.paint();
        let owner = l.paint_source(&items[at]).map(|n| n.0);
        let mut out = Path::new();
        let mut depth = 0i32;
        for i in &items[at + 1..] {
            match i.kind {
                PaintKind::PushTransform(_) | PaintKind::PushClip | PaintKind::PushLayer | PaintKind::PushAnchor(_) => depth += 1,
                PaintKind::PopTransform | PaintKind::PopClip | PaintKind::PopLayer | PaintKind::PopAnchor => depth -= 1,
                PaintKind::Text if out.points.len() < 1 << 18 => {
                    let inside = l.paint_source(i).is_some_and(|(n, _)| Some(n) == owner || self.doc.ancestors(n).any(|a| Some(a) == owner));
                    if inside {
                        self.outline_run(i, &mut out);
                    }
                }
                _ => {}
            }
            if depth < 0 {
                break;
            }
        }
        out
    }

    // --- Imagenes ---

    /// Bitmap de una imagen para dibujarla entera en un hueco de ese tamano.
    pub fn bitmap(&self, key: &str, w: f32, h: f32) -> Option<Arc<Bitmap>> {
        self.v.shared.images.borrow_mut().bitmap(key, w, h)
    }

    /// Imagen de una hoja de estilo: (clave, tamano natural), si ya esta lista.
    pub fn style_image(&mut self, u: &UrlRef) -> Option<(Rc<str>, svg::SvgSize)> {
        let key = self.v.shared.resolve(u)?;
        let info = self.v.shared.images.borrow().info(&key);
        match info {
            None => {
                self.missing.push(key);
                None
            }
            Some((Status::Ready, Some(s))) => Some((key, s)),
            _ => None,
        }
    }

    pub fn quality(st: &ComputedStyle) -> ImageQuality {
        match st.inherited.image_rendering {
            ImageRendering::Pixelated | ImageRendering::CrispEdges => ImageQuality::Pixelated,
            _ => ImageQuality::High,
        }
    }

    fn replaced(&mut self, i: &PaintItem, st: &ComputedStyle) {
        let Some((n, part)) = self.v.layout.paint_source(i) else { return };
        let shared = self.v.shared.clone();
        if part != Part::Element {
            // Imagen generada: `content: url()` o `list-style-image`.
            let url = match &st.misc.content {
                Content::Items(items) => items.iter().find_map(|c| match c {
                    ContentItem::Image(Image::Url(u)) => Some(u.clone()),
                    _ => None,
                }),
                _ => None,
            };
            let url = url.or_else(|| st.inherited.list_style_image.url().cloned());
            if let Some((key, _)) = url.and_then(|u| self.style_image(&u)) {
                let r = self.snap(i.rect);
                if let Some(b) = self.bitmap(&key, r.w, r.h) {
                    self.rec.image(&b, whole(&b), r, Self::quality(st));
                }
            }
            return;
        }
        let Some(e) = self.doc.element(n) else { return };
        if e.namespace == Namespace::Svg {
            return self.inline_svg(n, i.rect);
        }
        let kind = shared.forms.borrow().kind(n);
        if let Some(k) = kind.filter(|k| *k != Kind::ImageButton) {
            return controls::paint_content(self, n, k, st, i.rect);
        }
        if e.is_html("video") && self.video(n, i, st) {
            return;
        }
        if e.is_html("canvas") {
            // La imagen de un lienzo WebGL la pone el anfitrion por debajo, por un hueco (si tiene
            // alfa, sobre el color liso que haya debajo: ver `Recorder::gl_hole`).
            let layer = shared.gl_layers.borrow().get(&n).copied().filter(|_| self.v.env.gl_overlay);
            if let Some(l) = layer {
                let natural = rsm_layout::NaturalSize::fixed(l.width as f32, l.height as f32);
                let (dest, frame, radii) = self.fit(natural, i, st);
                if self.rec.gl_hole(l.ctx, l.opaque, dest, frame, radii) {
                    return;
                }
                // Aqui no cabe un hueco: el lienzo entregara su imagen; mientras, la que hubiera.
                let mut refused = self.v.shared.gl_refused.borrow_mut();
                if !refused.contains(&n) {
                    refused.push(n);
                }
            }
            let shared = &self.v.shared;
            let img = shared.canvases.borrow().get(&n).cloned();
            if let Some(img) = img {
                let natural = rsm_layout::NaturalSize::fixed(img.width as f32, img.height as f32);
                self.fitted(|_, _, _| Some(img.clone()), natural, i, st, Self::quality(st));
            }
            return;
        }
        if e.is_html("audio") {
            return mediaui::paint(self, n, st, i.rect, false);
        }
        match shared.node_image(n) {
            Some((image, Status::Ready, size)) => self.object(&image.key, size, i, st),
            Some((_, Status::Loading, _)) => {}
            _ if e.is_html("img") => controls::paint_broken(self, i.rect, st, e.attr("alt")),
            _ if e.is_html("progress") || e.is_html("meter") => controls::paint_meter(self, n, i.rect, st),
            // El contenido de un marco lo pinta su propio documento: aqui solo va el hueco.
            // Salvo el de un documento en blanco, que se copia debajo (lo que va tras el hueco lo tapa).
            _ if crate::frames::is_frame(e) => {
                blankframe::paint(self, n, i, st);
                self.rec.frame_slot(crate::frames::key(n), &self.snap(i.rect));
            }
            _ => {}
        }
    }

    /// Fotograma actual de un video y sus controles. `false` si toca el `poster` (o nada).
    fn video(&mut self, n: NodeId, i: &PaintItem, st: &ComputedStyle) -> bool {
        let shared = &self.v.shared;
        let (size, poster) = {
            let g = shared.media.borrow();
            (g.size(n), g.get(n).is_none_or(|m| m.shows_poster()))
        };
        let has_poster = matches!(shared.node_image(n), Some((_, Status::Ready, _)));
        let mut done = false;
        if let Some((w, h)) = size.filter(|_| !(poster && has_poster)) {
            let natural = rsm_layout::NaturalSize::fixed(w as f32, h as f32);
            let (dest, frame, radii) = self.fit(natural, i, st);
            // Mejor un hueco que el anfitrion rellena sin pasar por la pagina; si no, la imagen.
            let player = shared.media.borrow().overlay_player(n).filter(|_| self.v.env.video_overlay);
            let holed = player.is_some_and(|p| self.rec.hole(p, dest, frame, radii));
            shared.media.borrow_mut().set_overlay(n, holed);
            if !holed {
                self.fitted(|p, w, _| p.v.shared.media.borrow_mut().picture(n, w), natural, i, st, ImageQuality::Low);
            }
            done = true;
        }
        let full = self.v.fullscreen_element() == Some(n);
        if done {
            self.cues(n, i, st, full);
        }
        if self.media_controls(n, full) {
            if !done
                && has_poster
                && let Some((image, _, size)) = shared.node_image(n)
            {
                self.object(&image.key, size, i, st);
            }
            mediaui::paint(self, n, st, i.rect, full);
            done = true;
        }
        done
    }

    fn media_controls(&self, n: NodeId, full: bool) -> bool {
        let wanted = self.v.shared.media.borrow().get(n).and_then(|m| m.controls);
        mediaui::has_controls(self.doc, n, full, wanted)
    }

    /// Los subtitulos sobre la imagen del video, por encima de sus controles si se ven.
    fn cues(&mut self, n: NodeId, i: &PaintItem, st: &ComputedStyle, full: bool) {
        let shared = &self.v.shared;
        let (cues, size) = {
            let g = shared.media.borrow();
            let cues = g.get(n).map(|m| m.cues.clone()).unwrap_or_default();
            (cues, g.size(n))
        };
        let Some((w, h)) = size.filter(|_| !cues.is_empty()) else { return };
        let natural = rsm_layout::NaturalSize::fixed(w as f32, h as f32);
        let (dest, frame, _) = self.fit(natural, i, st);
        let seen = dest.intersect(&frame);
        let s = self.s;
        let mut area = rsm_layout::Rect::new(seen.x / s, seen.y / s, seen.w / s, seen.h / s);
        if self.media_controls(n, full) && mediaui::controls_shown(self, n) {
            area.h = (area.h - mediaui::BAR).max(0.0);
        }
        crate::cues::paint(self, n, st, area, &cues);
    }

    /// Imagen con `object-fit` y `object-position`, recortada al hueco.
    fn object(&mut self, key: &str, size: Option<rsm_layout::NaturalSize>, i: &PaintItem, st: &ComputedStyle) {
        let Some(size) = size else { return };
        self.fitted(|p, w, h| p.bitmap(key, w, h), size, i, st, Self::quality(st));
    }

    /// Coloca en el hueco la imagen que da `get` para un ancho y alto en pixeles.
    fn fitted(
        &mut self,
        get: impl FnOnce(&Self, f32, f32) -> Option<Arc<Bitmap>>,
        size: rsm_layout::NaturalSize,
        i: &PaintItem,
        st: &ComputedStyle,
        quality: ImageQuality,
    ) {
        let (dest, frame, radii) = self.fit(size, i, st);
        let Some(b) = get(self, dest.w, dest.h) else { return };
        let over = dest.x < frame.x - 0.5 || dest.y < frame.y - 0.5 || dest.right() > frame.right() + 0.5 || dest.bottom() > frame.bottom() + 0.5;
        let clip = over || !radii.is_zero();
        if clip {
            self.rec.push_clip(frame, radii);
        }
        self.rec.image(&b, whole(&b), dest, quality);
        if clip {
            self.rec.pop();
        }
    }

    /// Donde va un contenido de ese tamano natural segun `object-fit` y `object-position`, la
    /// caja que lo recorta y sus radios, en pixeles.
    fn fit(&self, size: rsm_layout::NaturalSize, i: &PaintItem, st: &ComputedStyle) -> (Rect, Rect, Radii) {
        let (bw, bh) = (i.rect.w, i.rect.h);
        let ratio = size.ratio();
        let natural = (size.width.unwrap_or(bw), size.height.unwrap_or(bh));
        let fit = |cover: bool| match ratio {
            Some(r) if (bw / bh > r) != cover => (bh * r, bh),
            Some(r) => (bw, bw / r),
            None => (bw, bh),
        };
        let (w, h) = match st.layout.object_fit {
            ObjectFit::Fill => (bw, bh),
            ObjectFit::Contain => fit(false),
            ObjectFit::Cover => fit(true),
            ObjectFit::None => natural,
            ObjectFit::ScaleDown => {
                let c = fit(false);
                if natural.0 < c.0 { natural } else { c }
            }
        };
        let p = &st.layout.object_position;
        let (x, y) = (i.rect.x + p.x.resolve(bw - w), i.rect.y + p.y.resolve(bh - h));
        // Los radios del elemento recortan tambien su contenido.
        (self.snap(rsm_layout::Rect::new(x, y, w, h)), self.snap(i.rect), boxes::content_radii(st, i.rect, self.s))
    }

    fn inline_svg(&mut self, n: NodeId, r: rsm_layout::Rect) {
        let key = (self.v.style_gen, self.doc.version());
        let size = (r.w.to_bits(), r.h.to_bits());
        let dest = self.scaled(r);
        let cached = self.canvas.vectors.get(&n).filter(|c| (c.0, c.1) == key && c.2 == size).map(|c| c.3.clone());
        let list = cached.unwrap_or_else(|| {
            let shaper = self.v.shared.shaper();
            let mut pics = svg::Pictures { zoom: self.s, ..Default::default() };
            let l = Arc::new(svg::render(self.doc, Some((&self.v.styles, &self.v.svg_hidden.1)), &shaper, n, (r.w, r.h), Some(&*self.v.shared), &mut pics));
            // Con imagenes puede cambiar sin que cambie el documento (otro fotograma, pixeles que
            // llegan): se convierte en cada fotograma, que ademas dice que siguen a la vista.
            let key = if pics.used { (u64::MAX, u64::MAX) } else { key };
            let old = self.canvas.vectors.insert(n, (key.0, key.1, size, l.clone()));
            // Si sale igual, se conserva la anterior para no repintarla.
            let same =
                |a: &DisplayList| a.items == l.items && a.images.len() == l.images.len() && a.images.iter().zip(&l.images).all(|(a, b)| Arc::ptr_eq(a, b));
            match old {
                Some(o) if o.2 == size && same(&o.3) => {
                    self.canvas.vectors.insert(n, (key.0, key.1, size, o.3.clone()));
                    o.3
                }
                _ => l,
            }
        });
        if !list.items.is_empty() {
            self.rec.embed(&list, dest, (self.s, self.s), Arc::as_ptr(&list) as usize as u64);
        }
    }

    // --- Detalles ---

    fn symbol(&mut self, i: &PaintItem, st: &ComputedStyle) {
        let r = self.scaled(i.rect);
        if !self.rec.visible(&r) {
            return;
        }
        let c = util::color(st.resolve_color(&st.text.color));
        let name = match &st.inherited.list_style_type {
            ListStyleType::Named(n) => n.0.clone(),
            _ => "disc".into(),
        };
        // Como en Chrome: un punto de `ancho - 2` a media altura del ascenso.
        let d = (i.rect.w - 2.0).max(1.0);
        let b = rsm_layout::Rect::new(i.rect.x + 1.0, i.rect.y + (i.rect.h / 2.0).floor(), d, d);
        let r = self.scaled(b);
        let mid = Point::new(r.x + r.w / 2.0, r.y + r.h / 2.0);
        match &*name {
            "square" => self.rec.rect(self.snap(b), c),
            "circle" => {
                let w = self.s.max(1.0);
                let p = Path::ellipse(mid, (r.w - w) / 2.0, (r.h - w) / 2.0);
                self.rec.stroke_path(p, rsm_gfx::Stroke { width: w, ..Default::default() }, c);
            }
            _ => self.rec.fill_path(Path::ellipse(mid, r.w / 2.0, r.h / 2.0), FillRule::NonZero, c),
        }
    }

    fn outline(&mut self, i: &PaintItem, st: &ComputedStyle) {
        let r = self.snap(i.rect);
        let s = &st.surround;
        let node = self.v.layout.paint_source(i).map(|n| n.0);
        let auto = s.outline_style == OutlineStyle::Auto;
        let w = if auto { self.line(2.0) } else { self.line(s.outline_width.0) };
        if w <= 0.0 || !self.rec.visible(&r.inflate(64.0, 64.0)) {
            return;
        }
        let mut c = util::color(st.resolve_color(&s.outline_color));
        if auto && s.outline_color == rsm_css::Color::Current {
            c = Color::rgb(16, 16, 16);
        } else if let Some(v) = node.and_then(|n| self.visited(n)) {
            c = util::color(v.outline_color);
        }
        let d = (s.outline_offset.0 * self.s).round().max(-r.w.min(r.h) / 2.0);
        let o = r.inflate(d + w, d + w);
        let base = outer_radii(st, i.rect, self.s);
        let radii = Radii(base.0.map(|(x, y)| {
            if x > 0.0 && y > 0.0 {
                ((x + d + w).max(0.0), (y + d + w).max(0.0))
            } else if auto {
                (w, w)
            } else {
                (0.0, 0.0)
            }
        }));
        let style = match s.outline_style {
            OutlineStyle::Auto | OutlineStyle::Solid | OutlineStyle::None => rsm_gfx::BorderStyle::Solid,
            OutlineStyle::Dotted => rsm_gfx::BorderStyle::Dotted,
            OutlineStyle::Dashed => rsm_gfx::BorderStyle::Dashed,
            OutlineStyle::Double => rsm_gfx::BorderStyle::Double,
            OutlineStyle::Groove => rsm_gfx::BorderStyle::Groove,
            OutlineStyle::Ridge => rsm_gfx::BorderStyle::Ridge,
            OutlineStyle::Inset => rsm_gfx::BorderStyle::Inset,
            OutlineStyle::Outset => rsm_gfx::BorderStyle::Outset,
        };
        self.rec.border(o, radii, [rsm_gfx::BorderSide { width: w, color: c, style }; 4]);
    }

    fn collapsed(&mut self, i: &PaintItem) {
        let edges = self.v.layout.collapsed_borders(i);
        // Los segmentos contiguos iguales se unen para que no se noten las juntas.
        let mut lines: BTreeMap<(i32, i32, bool), Rect> = BTreeMap::new();
        let mut done: Vec<(Rect, Color, rsm_gfx::BorderStyle, bool)> = Vec::new();
        for (r, st, side) in edges {
            let s = &st.surround;
            let (c, style) = match side {
                0 => (&s.border_top_color, s.border_top_style),
                1 => (&s.border_right_color, s.border_right_style),
                2 => (&s.border_bottom_color, s.border_bottom_style),
                _ => (&s.border_left_color, s.border_left_style),
            };
            if matches!(style, BorderStyle::None | BorderStyle::Hidden) {
                continue;
            }
            let vertical = side % 2 == 1;
            let mut q = self.snap(r);
            if vertical {
                q.w = self.line(r.w);
            } else {
                q.h = self.line(r.h);
            }
            done.push((q, util::color(st.resolve_color(c)), boxes::border_style(style), vertical));
        }
        lines.clear();
        for (q, c, style, vertical) in done {
            let solid = !matches!(style, rsm_gfx::BorderStyle::Dotted | rsm_gfx::BorderStyle::Dashed | rsm_gfx::BorderStyle::Double);
            if solid {
                self.rec.rect(q, c);
            } else {
                let mut sides = [rsm_gfx::BorderSide::default(); 4];
                let k = if vertical { 3 } else { 0 };
                sides[k] = rsm_gfx::BorderSide { width: if vertical { q.w } else { q.h }, color: c, style };
                self.rec.border(q, Radii::default(), sides);
            }
        }
    }
}

/// Caja de contenido dentro de la caja de borde `r`.
pub(crate) fn content_box(st: &ComputedStyle, r: rsm_layout::Rect) -> rsm_layout::Rect {
    boxes::reference_box(st, r, BgBox::ContentBox)
}

/// Caja de relleno dentro de la caja de borde `r`.
pub(crate) fn padding_box(st: &ComputedStyle, r: rsm_layout::Rect) -> rsm_layout::Rect {
    boxes::reference_box(st, r, BgBox::PaddingBox)
}

/// El elemento solo es un grupo por una mascara que no oculta nada de su caja de borde
/// ([`boxes::opaque_mask`]): se pinta como un recorte, sin capa.
fn mask_is_clip(st: &ComputedStyle) -> bool {
    let e = &st.effects;
    e.opacity.0 >= 1.0
        && e.filter.is_empty()
        && e.backdrop_filter.is_empty()
        && e.mix_blend_mode == rsm_css::values::BlendMode::Normal
        && e.isolation != Isolation::Isolate
        && e.clip_path == ClipPath::None
        && e.clip == Clip::Auto
        && rsm_layout::masked(st)
        && boxes::opaque_mask(st)
}

pub(crate) fn whole(b: &Bitmap) -> Rect {
    Rect::new(0.0, 0.0, b.width as f32, b.height as f32)
}

fn blend_mode(m: rsm_css::values::BlendMode) -> BlendMode {
    use rsm_css::values::BlendMode as B;
    match m {
        B::Normal | B::PlusDarker => BlendMode::Normal,
        B::Multiply => BlendMode::Multiply,
        B::Screen => BlendMode::Screen,
        B::Overlay => BlendMode::Overlay,
        B::Darken => BlendMode::Darken,
        B::Lighten => BlendMode::Lighten,
        B::ColorDodge => BlendMode::ColorDodge,
        B::ColorBurn => BlendMode::ColorBurn,
        B::HardLight => BlendMode::HardLight,
        B::SoftLight => BlendMode::SoftLight,
        B::Difference => BlendMode::Difference,
        B::Exclusion => BlendMode::Exclusion,
        B::Hue => BlendMode::Hue,
        B::Saturation => BlendMode::Saturation,
        B::Color => BlendMode::Color,
        B::Luminosity => BlendMode::Luminosity,
        B::PlusLighter => BlendMode::PlusLighter,
    }
}
