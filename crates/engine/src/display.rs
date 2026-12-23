//! Grabacion de la display list y calculo de la zona que cambio respecto a la anterior.
//!
//! De cada orden de dibujo se guarda una huella de su aspecto, independiente de su posicion,
//! ademas de donde esta y que ocupa. Asi, tras desplazar la pagina, lo que solo se movio con
//! ella no se vuelve a pintar.
//!
//! La lista abarca mas que el viewport y anota que grupos no siguen al documento (fijos,
//! `sticky`, pulgar de la barra), para poder desplazarla sin volver a grabarla: ver
//! [`crate::compose`].

use crate::compose::{Move, Space};
use rsm_gfx::codec::graph_digest;
use rsm_gfx::filter::Graph;
use rsm_gfx::{
    BlendMode, BorderSide, Builder, Color, DisplayList, FillRule, Filter, GlyphInstance, IRect, Image, ImageQuality, Item, Paint, Path, Point, Radii, Rect,
    Stroke, Transform,
};
use rsm_text::{Font, Synthesis};
use std::sync::Arc;

/// Distancia a la que se busca de nuevo la coincidencia entre dos listas.
const LOOKAHEAD: usize = 48;
/// Zonas separadas como mucho.
const MAX_ZONES: usize = 12;

#[derive(Clone, Copy)]
pub(crate) struct Hash(u64);

impl Hash {
    pub fn new(tag: u32) -> Self {
        let mut h = Self(0x9e37_79b9_7f4a_7c15);
        h.u(tag);
        h
    }
    pub fn u(&mut self, v: u32) -> &mut Self {
        self.0 = (self.0 ^ u64::from(v)).wrapping_mul(0x0100_0000_01b3).rotate_left(23) ^ 0x5bd1_e995;
        self
    }
    pub fn l(&mut self, v: u64) -> &mut Self {
        self.u(v as u32).u((v >> 32) as u32)
    }
    /// Medidas en dieciseisavos de pixel.
    pub fn f(&mut self, v: f32) -> &mut Self {
        self.u((v * 16.0).round() as i32 as u32)
    }
    /// Factores sin unidades.
    pub fn k(&mut self, v: f32) -> &mut Self {
        self.u((v * 4096.0).round() as i32 as u32)
    }
    pub fn c(&mut self, c: Color) -> &mut Self {
        self.u(u32::from_le_bytes([c.r, c.g, c.b, c.a]))
    }
    fn size(&mut self, r: &Rect) -> &mut Self {
        self.f(r.w).f(r.h)
    }
    fn radii(&mut self, r: &Radii) -> &mut Self {
        for (x, y) in r.0 {
            self.f(x).f(y);
        }
        self
    }
    fn path(&mut self, p: &Path, o: Point) -> &mut Self {
        self.u(p.verbs.len() as u32);
        for q in &p.points {
            self.f(q.x - o.x).f(q.y - o.y);
        }
        self
    }
    fn paint(&mut self, p: &Paint, o: Point) -> &mut Self {
        match p {
            Paint::Solid(c) => self.c(*c),
            Paint::Gradient(g) => {
                use rsm_gfx::list::GradientKind as K;
                // El origen del gradiente se desplaza con la caja salvo que este fijo.
                let t = &g.transform;
                let at = |x: f32, y: f32| {
                    let (x, y) = t.apply_xy(x, y);
                    (x - o.x, y - o.y)
                };
                let v = match g.kind {
                    K::Linear { start, end } => [at(start.x, start.y), at(end.x, end.y), (0.0, 0.0)],
                    K::Radial { c0, r0, c1, r1 } => [at(c0.x, c0.y), at(c1.x + r1, c1.y), (r0, 0.0)],
                    K::Conic { center, start_angle, end_angle } => [at(center.x, center.y), (start_angle, end_angle), (0.0, 0.0)],
                };
                for (x, y) in v {
                    self.f(x).f(y);
                }
                self.k(t.a).k(t.b).k(t.c).k(t.d).u(g.spread as u32);
                for (p, c) in &g.stops {
                    self.k(*p).c(*c);
                }
                self
            }
        }
    }
}

/// Hueco de un marco (`<iframe>`) en la lista: donde va su contenido, que pinta otro
/// documento. Lo que se grabe despues de `mark` queda por encima.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Slot {
    pub key: u32,
    /// Caja de contenido en el dispositivo, tal como se grabo.
    pub rect: IRect,
    /// Parte que dejan ver los recortes abiertos.
    pub clip: IRect,
    /// Primera marca posterior al hueco.
    pub mark: u32,
    pub space: u16,
}

#[derive(Clone, Copy, Debug)]
pub(crate) struct Mark {
    pub hash: u64,
    /// Posicion en el dispositivo del punto al que se refiere la huella.
    pub at: (f32, f32),
    pub bounds: IRect,
    /// Tamano de un rectangulo liso, que no entra en la huella: si solo cambia el, basta con
    /// repintar la diferencia.
    pub size: Option<(f32, f32)>,
    /// Elementos de la lista que lo dibujan.
    pub items: (u32, u32),
    /// Indice en los espacios de la lista.
    pub space: u16,
    /// Filtra lo que tiene debajo.
    pub backdrop: bool,
}

struct Clip {
    hash: u64,
    /// Con esquinas redondeadas o de un trazado: lo de dentro ya no es un rectangulo.
    shaped: bool,
    /// `None` en el limite de un espacio, que no recorta: solo acota lo que se graba.
    at: Option<(f32, f32)>,
    /// Recorte efectivo en el dispositivo, con los anteriores.
    bounds: Rect,
}

struct Layer {
    hash: u64,
    /// Cuanto se extiende el contenido por los filtros.
    outset: f32,
}

#[derive(Clone, Copy)]
enum Open {
    Clip,
    Transform,
    Layer,
    /// Grupo con su propio espacio: el anterior y cuantos recortes habia.
    Space(u16, usize),
    /// Los dos anteriores se cierran juntos.
    Joined,
}

pub(crate) struct Recorder {
    b: Builder,
    marks: Vec<Mark>,
    slots: Vec<Slot>,
    transforms: Vec<Transform>,
    clips: Vec<Clip>,
    layers: Vec<Layer>,
    stack: Vec<Open>,
    /// Zona que abarca la lista; contiene al viewport.
    view: Rect,
    port: Rect,
    /// El primero es el del propio documento.
    spaces: Vec<Space>,
    space: u16,
    videos: Vec<Hole>,
    moves: Vec<Move>,
    /// Algo depende del desplazamiento de una forma que no es una traslacion.
    pub rigid: bool,
    /// Fondo de la lista, debajo de todo.
    background: Color,
    /// Marcas que son un rectangulo de color liso y opaco: su indice, lo que tapa en el
    /// dispositivo y el color. Dicen que hay debajo de un lienzo con alfa.
    solids: Vec<(u32, Rect, Color)>,
}

/// Lista terminada con sus marcas.
pub(crate) struct Recorded {
    pub list: Arc<DisplayList>,
    pub marks: Vec<Mark>,
    pub slots: Vec<Slot>,
    pub spaces: Vec<Space>,
    pub moves: Vec<Move>,
    pub rigid: bool,
    pub videos: Vec<Hole>,
}

/// Hueco transparente por el que se ve un video, o un lienzo WebGL (`gl`), que el anfitrion
/// compone por debajo.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) struct Hole {
    /// Reproductor, o contexto WebGL si `gl`.
    pub player: u32,
    pub gl: bool,
    /// Color liso (RGBA, `0xRRGGBBFF`) que la pagina tiene debajo de un lienzo con alfa; 0 si es
    /// opaco o un video.
    pub backdrop: u32,
    /// Donde va el fotograma entero y la parte que puede verse, en el dispositivo al grabar.
    pub dest: Rect,
    pub area: IRect,
    pub space: u16,
}

impl Recorder {
    pub fn new(view: Rect, port: Rect, background: Color) -> Self {
        Self {
            b: Builder::new().with_background(background),
            marks: Vec::new(),
            slots: Vec::new(),
            transforms: vec![Transform::IDENTITY],
            clips: Vec::new(),
            layers: Vec::new(),
            stack: Vec::new(),
            view,
            port,
            spaces: vec![Space::Document],
            space: 0,
            videos: Vec::new(),
            moves: Vec::new(),
            rigid: false,
            background,
            solids: Vec::new(),
        }
    }

    fn ctm(&self) -> Transform {
        self.transforms.last().copied().unwrap_or(Transform::IDENTITY)
    }

    /// Lo que se dibuje hasta el `pop` sigue su propia regla al desplazar el documento.
    pub fn push_space(&mut self, s: Space) {
        if self.transforms.len() > 1 || self.spaces.len() >= usize::from(u16::MAX) {
            // Dentro de una transformacion el movimiento no es una simple traslacion.
            self.rigid = true;
            return self.push_transform(Transform::IDENTITY);
        }
        self.stack.push(Open::Space(self.space, self.clips.len()));
        // Los recortes de fuera se mueven de otra forma: no sirven para descartar nada.
        let bounds = if matches!(s, Space::Fixed) { self.port } else { self.view };
        self.clips.push(Clip { hash: 0, shaped: false, at: None, bounds });
        self.spaces.push(s);
        let id = (self.spaces.len() - 1) as u16;
        self.moves.push(Move { item: self.b.len() as u32, space: id, parent: self.space });
        self.space = id;
        self.b.push_transform(Transform::IDENTITY);
    }

    /// Sin transformaciones abiertas las coordenadas son las del dispositivo.
    pub fn plain(&self) -> bool {
        self.transforms.len() == 1
    }

    fn limit(&self) -> Rect {
        let r = self.clips.last().map_or(self.view, |c| c.bounds);
        let o: f32 = self.layers.iter().map(|l| l.outset).sum();
        if o > 0.0 { r.inflate(o, o) } else { r }
    }

    /// Algo de `r` puede llegar a verse.
    pub fn visible(&self, r: &Rect) -> bool {
        let d = self.ctm().map_rect(r);
        let l = self.limit();
        d.x < l.right() && d.right() > l.x && d.y < l.bottom() && d.bottom() > l.y
    }

    /// Parte de `r` que puede verse, si no hay transformaciones.
    pub fn clip_to_view(&self, r: &Rect) -> Rect {
        if self.plain() { r.intersect(&self.limit()) } else { *r }
    }

    /// Anade la marca de una orden que ocupa `r` en las coordenadas actuales.
    fn mark(&mut self, mut h: Hash, r: &Rect) -> bool {
        if !r.is_finite() || !self.visible(r) {
            return false;
        }
        let t = self.ctm();
        let at = t.apply_xy(r.x, r.y);
        h.k(t.a).k(t.b).k(t.c).k(t.d);
        for c in &self.clips {
            if let Some(c_at) = c.at {
                h.l(c.hash).f(c_at.0 - at.0).f(c_at.1 - at.1);
            }
        }
        for l in &self.layers {
            h.l(l.hash);
        }
        let o: f32 = self.layers.iter().map(|l| l.outset).sum();
        let d = t.map_rect(r).inflate(o, o);
        let limit = self.clips.last().map_or(self.view, |c| c.bounds);
        let d = d.intersect(&if o > 0.0 { limit.inflate(o, o) } else { limit }).intersect(&self.view);
        let item = self.b.len() as u32;
        self.marks.push(Mark { hash: h.0, at, bounds: d.round_out().inflate(1), size: None, items: (item, item + 1), space: self.space, backdrop: false });
        true
    }

    /// Abre en lo ya pintado un hueco transparente para el video de `player`: `dest` es donde
    /// va el fotograma entero y `frame` (con sus `radii`) lo que lo recorta. Lo que se pinte
    /// despues queda encima. Dentro de una traslacion o una escala positiva el hueco sigue siendo
    /// un rectangulo del dispositivo. `false` si aqui no se puede (dentro de un giro, un sesgo o
    /// una capa) y hay que dibujar el fotograma como una imagen.
    pub fn hole(&mut self, player: u32, dest: Rect, frame: Rect, radii: Radii) -> bool {
        self.open_hole(player, false, 0, dest, frame, radii)
    }

    /// Como [`Self::hole`], para la imagen presentada del contexto WebGL `ctx`. Un lienzo con
    /// alfa (no `opaque`) se compone sobre lo que la pagina tiene debajo, que tiene que ser un
    /// color liso (el fondo de la pagina o de una caja que lo cubre entero): si no, `false`.
    pub fn gl_hole(&mut self, ctx: u32, opaque: bool, dest: Rect, frame: Rect, radii: Radii) -> bool {
        let mut backdrop = 0;
        if !opaque {
            let area = self.ctm().map_rect(&dest.intersect(&frame)).intersect(&self.limit());
            let Some(c) = self.backdrop_under(&area) else { return false };
            backdrop = u32::from_be_bytes([c.r, c.g, c.b, 0xFF]);
        }
        self.open_hole(ctx, true, backdrop, dest, frame, radii)
    }

    /// Color liso y opaco que hay debajo de `area` (en el dispositivo) en lo ya grabado: el de
    /// la ultima marca que la toca, si es un rectangulo liso que la cubre entera y del mismo
    /// espacio de desplazamiento; si ninguna la toca, el fondo de la lista.
    fn backdrop_under(&self, area: &Rect) -> Option<Color> {
        let touch = area.round_out();
        for (i, m) in self.marks.iter().enumerate().rev() {
            // Las marcas llevan un pixel de margen: lo que solo roza el borde no cuenta.
            if !m.bounds.inflate(-1).intersects(&touch) {
                continue;
            }
            let solid = self.solids.binary_search_by_key(&(i as u32), |s| s.0).ok().map(|k| self.solids[k]);
            let (_, r, c) = solid.filter(|_| m.space == self.space)?;
            let covers = r.x <= area.x + 0.01 && r.y <= area.y + 0.01 && r.right() >= area.right() - 0.01 && r.bottom() >= area.bottom() - 0.01;
            return covers.then_some(c);
        }
        (self.background.a == 255).then_some(self.background)
    }

    fn open_hole(&mut self, player: u32, gl: bool, backdrop: u32, dest: Rect, frame: Rect, radii: Radii) -> bool {
        let t = self.ctm();
        if !t.is_axis_aligned() || !self.layers.is_empty() || self.videos.iter().filter(|h| h.gl == gl).count() >= 16 {
            return false;
        }
        // Lo que el navegador acepta de un hueco (`rsm_protocol::Rect::is_sane`): uno mas grande
        // o mas lejos se pinta en la pagina, sin hueco.
        if !hole_fits(&t.map_rect(&dest).round_out()) {
            return false;
        }
        let seen = dest.intersect(&frame);
        let mut h = Hash::new(if gl { 22 } else { 21 });
        h.u(player).size(&dest).f(dest.x - seen.x).f(dest.y - seen.y).radii(&radii);
        if !self.mark(h, &seen) {
            // Fuera de lo grabado: no hay nada que abrir, pero tampoco que dibujar.
            return true;
        }
        let item = self.b.len() as u32;
        // Una capa vacia que conserva del fondo solo lo que ella cubre: lo borra.
        self.b.push_clip_rounded_rect(seen, radii).push_layer(1.0, BlendMode::DestinationIn, Vec::new()).pop_layer().pop_clip();
        let limit = self.clips.last().map_or(self.view, |c| c.bounds);
        if let Some(m) = self.marks.last_mut() {
            m.items = (item, self.b.len() as u32);
        }
        self.videos.push(Hole { player, gl, backdrop, dest: t.map_rect(&dest), area: t.map_rect(&seen).intersect(&limit).round_out(), space: self.space });
        true
    }

    pub fn rect(&mut self, r: Rect, p: impl Into<Paint>) {
        self.rounded_rect(r, Radii::default(), p);
    }

    /// Anota el hueco del marco `key`, que ocupa `r` en las coordenadas actuales.
    pub fn frame_slot(&mut self, key: u32, r: &Rect) {
        if !r.is_finite() || self.slots.len() >= crate::limits::MAX_FRAMES {
            return;
        }
        let d = self.ctm().map_rect(r);
        let limit = self.clips.last().map_or(self.view, |c| c.bounds);
        let rect = IRect::new(d.x.round() as i32, d.y.round() as i32, d.w.round() as i32, d.h.round() as i32);
        let clip = d.intersect(&limit).round_out().intersect(&rect);
        self.slots.push(Slot { key, rect, clip, mark: self.marks.len() as u32, space: self.space });
    }

    pub fn rounded_rect(&mut self, r: Rect, radii: Radii, p: impl Into<Paint>) {
        let p = p.into();
        if matches!(p, Paint::Solid(c) if c.a == 0) || r.w <= 0.0 || r.h <= 0.0 {
            return;
        }
        let mut h = Hash::new(1);
        let flat = matches!(p, Paint::Solid(_)) && radii.is_zero() && self.plain();
        if !flat {
            h.size(&r);
        }
        h.radii(&radii).paint(&p, Point::new(r.x, r.y));
        if self.mark(h, &r) {
            if let Some(m) = self.marks.last_mut().filter(|_| flat) {
                m.size = Some((r.w, r.h));
            }
            // Un rectangulo opaco sin capas ni recortes con forma: lo que tapa es exacto.
            if let Paint::Solid(c) = p
                && flat
                && c.a == 255
                && self.layers.is_empty()
                && !self.clips.iter().any(|c| c.shaped)
            {
                let limit = self.clips.last().map_or(self.view, |c| c.bounds);
                self.solids.push(((self.marks.len() - 1) as u32, self.ctm().map_rect(&r).intersect(&limit), c));
            }
            self.b.rounded_rect(r, radii, p);
        }
    }

    pub fn border(&mut self, r: Rect, radii: Radii, sides: [BorderSide; 4]) {
        let mut h = Hash::new(2);
        h.size(&r).radii(&radii);
        for s in &sides {
            h.f(s.width).c(s.color).u(s.style as u32);
        }
        if self.mark(h, &r) {
            self.b.border(r, radii, sides);
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub fn shadow(&mut self, r: Rect, radii: Radii, offset: Point, blur: f32, spread: f32, color: Color, inset: bool) {
        if color.a == 0 {
            return;
        }
        let mut h = Hash::new(3);
        h.size(&r).radii(&radii).f(offset.x).f(offset.y).f(blur).f(spread).c(color).u(u32::from(inset));
        let e = if inset { 0.0 } else { blur * 1.5 + spread.max(0.0) + 1.0 };
        let area = if inset { r } else { r.union(&r.translate(offset.x, offset.y)).inflate(e, e) };
        if self.mark(h, &area) {
            self.b.box_shadow(r, radii, offset, blur, spread, color, inset);
        }
    }

    /// `backdrop-filter` sobre `r`. Depende de lo que tenga debajo: quien compara las marcas
    /// debe repintarlo cuando eso cambie.
    pub fn backdrop(&mut self, r: Rect, radii: Radii, filters: Vec<Filter>) {
        let mut h = Hash::new(12);
        h.size(&r).radii(&radii);
        for f in &filters {
            match *f {
                Filter::Blur(v) => h.u(1).k(v),
                Filter::Brightness(v) => h.u(3).k(v),
                Filter::Contrast(v) => h.u(4).k(v),
                Filter::Grayscale(v) => h.u(5).k(v),
                Filter::HueRotate(v) => h.u(6).k(v),
                Filter::Invert(v) => h.u(7).k(v),
                Filter::Opacity(v) => h.u(8).k(v),
                Filter::Saturate(v) => h.u(9).k(v),
                Filter::Sepia(v) => h.u(10).k(v),
                Filter::LuminanceToAlpha => h.u(11),
                Filter::DropShadow { .. } => h.u(2),
            };
        }
        if self.mark(h, &r) {
            if let Some(m) = self.marks.last_mut() {
                m.backdrop = true;
            }
            self.b.push(Item::Backdrop { rect: r, radii, filters });
        }
    }

    pub fn glyphs(&mut self, font: &Font, size: f32, synthesis: Synthesis, color: Color, glyphs: Vec<GlyphInstance>, area: Rect) {
        if color.a == 0 || glyphs.is_empty() || !self.visible(&area) {
            return;
        }
        let mut h = Hash::new(4);
        h.l(font.key()).f(size).c(color).u(u32::from(synthesis.bold) | u32::from(synthesis.italic) << 1);
        for g in &glyphs {
            h.u(u32::from(g.id)).f(g.x - area.x).f(g.y - area.y);
        }
        if self.mark(h, &area) {
            let font = self.b.font(font);
            self.b.push(Item::Glyphs { font, size, color, bold: synthesis.bold, italic: synthesis.italic, glyphs: glyphs.into() });
        }
    }

    pub fn image(&mut self, img: &Arc<Image>, src: Rect, dest: Rect, quality: ImageQuality) {
        let mut h = Hash::new(5);
        h.l(Arc::as_ptr(img) as usize as u64).size(&dest).f(src.x).f(src.y).size(&src);
        if self.mark(h, &dest) {
            self.b.draw_image_part(img, src, dest, quality);
        }
    }

    pub fn fill_path(&mut self, p: Path, rule: FillRule, paint: impl Into<Paint>) {
        let (paint, b) = (paint.into(), p.bounds());
        let o = Point::new(b.x, b.y);
        let mut h = Hash::new(6);
        h.path(&p, o).paint(&paint, o);
        if self.mark(h, &b) {
            self.b.fill_path(p, rule, paint);
        }
    }

    pub fn stroke_path(&mut self, p: Path, s: Stroke, color: Color) {
        let e = s.width * s.miter_limit.max(1.0);
        let b = p.bounds().inflate(e, e);
        let mut h = Hash::new(7);
        h.path(&p, Point::new(b.x, b.y)).c(color).f(s.width).u(s.cap as u32);
        s.dashes.iter().for_each(|d| {
            h.f(*d);
        });
        if self.mark(h, &b) {
            self.b.stroke_path(p, s, color);
        }
    }

    /// Dibuja otra lista con su origen en `dest` y recortada a el. `id` identifica su contenido.
    pub fn embed(&mut self, list: &DisplayList, dest: Rect, scale: (f32, f32), id: u64) {
        let mut h = Hash::new(8);
        h.l(id).size(&dest).k(scale.0).k(scale.1);
        if !self.mark(h, &dest) {
            return;
        }
        let fonts: Vec<_> = list.fonts.iter().map(|f| self.b.font(f)).collect();
        let images: Vec<_> = list.images.iter().map(|i| self.b.image(i)).collect();
        self.b.push(Item::PushTransform(Transform::translate(dest.x, dest.y).pre(&Transform::scale(scale.0, scale.1))));
        for i in &list.items {
            let mut i = i.clone();
            match &mut i {
                Item::Glyphs { font, .. } => *font = fonts.get(font.0 as usize).copied().unwrap_or_default(),
                Item::Image { image, .. } => *image = images.get(image.0 as usize).copied().unwrap_or_default(),
                _ => {}
            }
            self.b.push(i);
        }
        self.b.push(Item::PopTransform);
        if let Some(m) = self.marks.last_mut() {
            m.items.1 = self.b.len() as u32;
        }
    }

    fn open_clip(&mut self, mut h: Hash, r: &Rect, shaped: bool) {
        let t = self.ctm();
        let at = t.apply_xy(r.x, r.y);
        h.k(t.a).k(t.b).k(t.c).k(t.d);
        let up = self.clips.last().map_or(self.view, |c| c.bounds);
        let bounds = t.map_rect(r).intersect(&up);
        self.clips.push(Clip { hash: h.0, shaped, at: Some(at), bounds });
        self.stack.push(Open::Clip);
    }

    pub fn push_clip(&mut self, r: Rect, radii: Radii) {
        let mut h = Hash::new(9);
        h.size(&r).radii(&radii);
        self.open_clip(h, &r, !radii.is_zero());
        if radii.is_zero() {
            self.b.push_clip_rect(r);
        } else {
            self.b.push_clip_rounded_rect(r, radii);
        }
    }

    pub fn push_clip_path(&mut self, p: Path, rule: FillRule) {
        let b = p.bounds();
        let mut h = Hash::new(10);
        h.path(&p, Point::new(b.x, b.y)).u(rule as u32);
        self.open_clip(h, &b, true);
        self.b.push_clip_path(p, rule);
    }

    pub fn push_transform(&mut self, t: Transform) {
        let t = if t.is_finite() { t } else { Transform::scale(0.0, 0.0) };
        self.transforms.push(self.ctm().pre(&t));
        self.stack.push(Open::Transform);
        self.b.push_transform(t);
    }

    pub fn push_layer(&mut self, opacity: f32, blend: BlendMode, filters: Vec<Filter>) {
        let mut h = Hash::new(11);
        h.k(opacity).u(blend as u32);
        let mut outset = 0.0;
        let s = self.ctm().mean_scale();
        for f in &filters {
            let (tag, v) = match *f {
                Filter::Blur(v) => {
                    outset += v * 3.0 * s;
                    (1, v)
                }
                Filter::DropShadow { offset, blur, color } => {
                    h.f(offset.x).f(offset.y).c(color);
                    outset += (blur * 3.0 + offset.x.abs().max(offset.y.abs())) * s;
                    (2, blur)
                }
                Filter::Brightness(v) => (3, v),
                Filter::Contrast(v) => (4, v),
                Filter::Grayscale(v) => (5, v),
                Filter::HueRotate(v) => (6, v),
                Filter::Invert(v) => (7, v),
                Filter::Opacity(v) => (8, v),
                Filter::Saturate(v) => (9, v),
                Filter::Sepia(v) => (10, v),
                Filter::LuminanceToAlpha => (11, 0.0),
            };
            h.u(tag).k(v);
        }
        self.layers.push(Layer { hash: h.0, outset });
        self.stack.push(Open::Layer);
        self.b.push_layer(opacity, blend, filters);
    }

    /// Una capa con un filtro de SVG sobre la caja `r`; su region puede salirse de ella.
    pub fn push_filter(&mut self, graph: Graph, r: Rect) {
        let mut h = Hash::new(13);
        h.l(graph_digest(&graph));
        let g = graph.region;
        let past = (r.x - g.x).max(g.right() - r.right()).max(r.y - g.y).max(g.bottom() - r.bottom()).max(0.0);
        let outset = (past + graph.reach() as f32) * self.ctm().mean_scale();
        self.layers.push(Layer { hash: h.0, outset });
        self.stack.push(Open::Layer);
        self.b.push_filter(Arc::new(graph));
        // Una orden que no pinta, con la marca de la region: un cambio del filtro se nota aunque
        // no haya contenido.
        let mut h = Hash::new(14);
        h.size(&g);
        if self.mark(h, &g) {
            self.b.rect(g, Color::TRANSPARENT);
        }
    }

    /// Une los dos ultimos niveles abiertos: un solo `pop` cerrara ambos.
    pub fn join(&mut self) {
        if self.stack.len() >= 2 {
            self.stack.push(Open::Joined);
        }
    }

    /// Cierra lo ultimo que se abrio.
    pub fn pop(&mut self) {
        match self.stack.pop() {
            Some(Open::Joined) => {
                self.pop();
                self.pop();
            }
            Some(Open::Clip) => {
                self.clips.pop();
                self.b.pop_clip();
            }
            Some(Open::Transform) => {
                self.transforms.pop();
                self.b.pop_transform();
            }
            Some(Open::Layer) => {
                self.layers.pop();
                self.b.pop_layer();
            }
            Some(Open::Space(outer, clips)) => {
                self.clips.truncate(clips);
                self.space = outer;
                self.b.pop_transform();
            }
            None => {}
        }
    }

    /// Cuantas cosas hay abiertas, para cerrarlas con [`Self::pop_to`].
    pub fn depth(&self) -> usize {
        self.stack.len()
    }

    pub fn pop_to(&mut self, depth: usize) {
        while self.stack.len() > depth {
            self.pop();
        }
    }

    pub fn finish(mut self) -> Recorded {
        self.pop_to(0);
        self.marks.shrink_to_fit();
        Recorded {
            list: Arc::new(self.b.finish()),
            marks: self.marks,
            slots: self.slots,
            spaces: self.spaces,
            moves: self.moves,
            rigid: self.rigid,
            videos: self.videos,
        }
    }
}

/// Zonas del dispositivo que difieren entre lo pintado y lo nuevo, si los pixeles de `area`
/// se desplazan antes `by`. Las marcas llegan ya en su posicion de cada fotograma.
pub(crate) fn damage(old: &[Mark], new: &[Mark], by: (i32, i32), area: IRect) -> Vec<IRect> {
    let moved = |m: &Mark| if by == (0, 0) { m.bounds } else { m.bounds.translate(by.0, by.1).union(&outside(m.bounds, area)) };
    let delta = (by.0 as f32, by.1 as f32);
    let place = |a: &Mark, b: &Mark| (b.at.0 - a.at.0 - delta.0).abs() < 0.01 && (b.at.1 - a.at.1 - delta.1).abs() < 0.01;
    let exact = |a: &Mark, b: &Mark| place(a, b) && a.size == b.size;
    let same = |a: &Mark, b: &Mark| a.hash == b.hash && (exact(a, b) || alike(a, b, by, area));
    let mut z = Zones::default();
    let (mut i, mut j) = (0, 0);
    while i < old.len() && j < new.len() {
        if same(&old[i], &new[j]) {
            if !exact(&old[i], &new[j]) {
                difference(moved(&old[i]), new[j].bounds).into_iter().for_each(|r| z.add(r));
            }
            (i, j) = (i + 1, j + 1);
            continue;
        }
        let mut found = None;
        'search: for d in 1..LOOKAHEAD * 2 {
            for a in 0..=d.min(LOOKAHEAD) {
                let b = d - a;
                if b <= LOOKAHEAD
                    && let (Some(x), Some(y)) = (old.get(i + a), new.get(j + b))
                    && same(x, y)
                {
                    found = Some((a, b));
                    break 'search;
                }
            }
        }
        let (a, b) = found.unwrap_or((1, 1));
        old[i..(i + a).min(old.len())].iter().for_each(|m| z.add(moved(m)));
        new[j..(j + b).min(new.len())].iter().for_each(|m| z.add(m.bounds));
        (i, j) = (i + a, j + b);
    }
    old[i.min(old.len())..].iter().for_each(|m| z.add(moved(m)));
    new[j.min(new.len())..].iter().for_each(|m| z.add(m.bounds));
    z.0
}

/// Dos rectangulos lisos del mismo color que coinciden en casi todo lo visible.
fn alike(a: &Mark, b: &Mark, by: (i32, i32), area: IRect) -> bool {
    if a.size.is_none() || b.size.is_none() {
        return false;
    }
    let size = |r: IRect| i64::from(r.w.max(0)) * i64::from(r.h.max(0));
    let (x, y) = (a.bounds.translate(by.0, by.1).intersect(&area), b.bounds.intersect(&area));
    let common = size(x.intersect(&y));
    common > 0 && common * 2 > size(x.union(&y))
}

/// Lo que cubre solo uno de los dos rectangulos, en franjas.
fn difference(a: IRect, b: IRect) -> Vec<IRect> {
    let i = a.intersect(&b);
    if i.is_empty() {
        return vec![a, b];
    }
    let mut v = Vec::new();
    for r in [a, b] {
        // Las marcas llevan un pixel de margen: las franjas se solapan con lo comun.
        v.extend(
            [
                IRect::from_ltrb(r.x, r.y, r.right(), i.y + 2),
                IRect::from_ltrb(r.x, i.bottom() - 2, r.right(), r.bottom()),
                IRect::from_ltrb(r.x, r.y, i.x + 2, r.bottom()),
                IRect::from_ltrb(i.right() - 2, r.y, r.right(), r.bottom()),
            ]
            .into_iter()
            .zip([r.y < i.y, r.bottom() > i.bottom(), r.x < i.x, r.right() > i.right()])
            .filter_map(|(q, differs)| differs.then_some(q)),
        );
    }
    v
}

/// `r` si se sale de `area`: esos pixeles no se desplazan.
fn outside(r: IRect, area: IRect) -> IRect {
    if area.contains(&r) { IRect::default() } else { r }
}

#[derive(Default)]
pub(crate) struct Zones(pub Vec<IRect>);

impl Zones {
    pub fn add(&mut self, r: IRect) {
        if r.is_empty() {
            return;
        }
        let mut r = r;
        let area = |r: IRect| i64::from(r.w) * i64::from(r.h);
        // Absorbe las que toca, salvo que juntas abarquen mucho mas que por separado; al
        // crecer puede tocar otras.
        while let Some(i) = self.0.iter().position(|z| z.intersects(&r) && area(z.union(&r)) <= area(*z) + area(r)) {
            r = r.union(&self.0.swap_remove(i));
        }
        self.0.push(r);
        if self.0.len() > MAX_ZONES {
            // Se unen las dos que menos superficie anaden.
            let mut best = (i64::MAX, 0, 1);
            for i in 0..self.0.len() {
                for j in i + 1..self.0.len() {
                    let (a, b) = (self.0[i], self.0[j]);
                    let cost = area(a.union(&b)) - area(a) - area(b);
                    if cost < best.0 {
                        best = (cost, i, j);
                    }
                }
            }
            let b = self.0.swap_remove(best.2);
            let a = self.0.swap_remove(best.1);
            self.add(a.union(&b));
        }
    }
}

/// Lado mayor de un hueco y alcance de su origen: los de `rsm_protocol::MAX_SIDE`.
pub(crate) const HOLE_MAX_SIDE: i32 = 16_384;

/// `r` (en el dispositivo) cabe en lo que el navegador acepta de un hueco.
pub(crate) fn hole_fits(r: &IRect) -> bool {
    let side = HOLE_MAX_SIDE;
    (0..=side).contains(&r.w) && (0..=side).contains(&r.h) && (-side..=2 * side).contains(&r.x) && (-side..=2 * side).contains(&r.y)
}

#[cfg(test)]
mod tests {
    use super::*;

    const AREA: IRect = IRect::new(0, 0, 100, 100);

    fn boxes(v: &[(f32, f32, Color)]) -> Vec<Mark> {
        let mut r = Recorder::new(Rect::new(0.0, 0.0, 100.0, 100.0), Rect::new(0.0, 0.0, 100.0, 100.0), Color::WHITE);
        for (x, y, c) in v {
            r.rect(Rect::new(*x, *y, 10.0, 10.0), *c);
        }
        r.finish().marks
    }

    const RED: Color = Color::rgb(255, 0, 0);

    /// Dentro de una traslacion o una escala el hueco del video sigue siendo un rectangulo del
    /// dispositivo (`translate(-50%)` del video de la portada de apple.com); con un giro, no.
    #[test]
    fn video_hole_inside_axis_aligned_transforms() {
        let view = Rect::new(0.0, 0.0, 100.0, 100.0);
        let mut r = Recorder::new(view, view, Color::WHITE);
        r.push_transform(Transform::translate(-30.0, 10.0));
        r.push_transform(Transform::scale(2.0, 2.0));
        let dest = Rect::new(20.0, 0.0, 40.0, 20.0);
        assert!(r.hole(7, dest, dest, Radii::default()));
        r.pop();
        r.pop();
        r.push_transform(Transform::rotate(0.3));
        assert!(!r.hole(8, dest, dest, Radii::default()));
        r.pop();
        let v = r.finish().videos;
        assert_eq!(v.len(), 1);
        assert_eq!(v[0].dest, Rect::new(10.0, 10.0, 80.0, 40.0));
        assert_eq!(v[0].area, IRect::new(10, 10, 80, 40));
    }

    /// Un hueco que el navegador no aceptaria (mas de 16384 de lado, o con el origen demasiado
    /// lejos) no se abre: el lienzo o el video se pinta en la pagina. Uno que solo asoma en
    /// parte, si.
    #[test]
    fn oversized_holes_are_not_opened() {
        let view = Rect::new(0.0, 0.0, 100.0, 100.0);
        let mut r = Recorder::new(view, view, Color::WHITE);
        let wide = Rect::new(0.0, 0.0, 20_000.0, 300.0);
        assert!(!r.gl_hole(1, true, wide, wide, Radii::default()));
        assert!(!r.hole(2, wide, wide, Radii::default()));
        let far = Rect::new(-17_000.0, 0.0, 17_050.0, 50.0);
        assert!(!r.gl_hole(3, true, far, far, Radii::default()));
        // Con escala, lo que cuenta es el tamano en el dispositivo.
        r.push_transform(Transform::scale(2.0, 2.0));
        let half = Rect::new(0.0, 0.0, 9_000.0, 50.0);
        assert!(!r.gl_hole(4, true, half, half, Radii::default()));
        r.pop();
        let edge = Rect::new(-16_000.0, 0.0, 16_384.0, 50.0);
        assert!(r.gl_hole(5, true, edge, edge, Radii::default()));
        assert!(r.hole(6, Rect::new(0.0, 0.0, 16_384.0, 16_384.0), view, Radii::default()));
        let v = r.finish().videos;
        assert_eq!(v.iter().map(|h| h.player).collect::<Vec<_>>(), [5, 6]);
    }

    /// Un lienzo con alfa solo va como capa sobre un color liso: el fondo de la lista, o el de
    /// la ultima caja opaca que lo cubre entero. Algo que no es liso debajo (un degradado, una
    /// caja que no lo cubre, un recorte redondeado) lo impide; lo pintado despues, encima, no.
    #[test]
    fn alpha_canvas_needs_a_solid_backdrop() {
        let view = Rect::new(0.0, 0.0, 100.0, 100.0);
        let canvas = Rect::new(10.0, 10.0, 40.0, 40.0);
        let hole = |build: &dyn Fn(&mut Recorder)| {
            let mut r = Recorder::new(view, view, Color::WHITE);
            build(&mut r);
            let ok = r.gl_hole(3, false, canvas, canvas, Radii::default());
            r.rect(Rect::new(20.0, 20.0, 5.0, 5.0), RED);
            ok.then(|| r.finish().videos[0].backdrop)
        };
        assert_eq!(hole(&|_| {}), Some(0xFFFF_FFFF));
        assert_eq!(hole(&|r| r.rect(Rect::new(0.0, 0.0, 60.0, 60.0), Color::rgb(1, 2, 3))), Some(0x0102_03FF));
        // Una caja lejos no cuenta; una que solo roza el borde, tampoco.
        assert_eq!(hole(&|r| r.rect(Rect::new(70.0, 70.0, 10.0, 10.0), RED)), Some(0xFFFF_FFFF));
        assert_eq!(hole(&|r| r.rect(Rect::new(50.0, 10.0, 10.0, 10.0), RED)), Some(0xFFFF_FFFF));
        assert_eq!(hole(&|r| r.rect(Rect::new(0.0, 0.0, 30.0, 60.0), RED)), None);
        assert_eq!(hole(&|r| r.rect(Rect::new(0.0, 0.0, 60.0, 60.0), Color::rgba(0, 0, 0, 128))), None);
        assert_eq!(
            hole(&|r| {
                r.push_clip(Rect::new(0.0, 0.0, 60.0, 60.0), Radii::uniform(4.0));
                r.rect(Rect::new(0.0, 0.0, 60.0, 60.0), RED);
                r.pop();
            }),
            None
        );
        // Una caja de otro espacio de desplazamiento (fija, o de un elemento con su propio scroll)
        // no se queda debajo al desplazar: no sirve de fondo. Una del mismo espacio, si.
        let big = Rect::new(0.0, 0.0, 60.0, 60.0);
        for s in [Space::Fixed, Space::Document] {
            assert_eq!(
                hole(&|r| {
                    r.push_space(s);
                    r.rect(big, RED);
                    r.pop();
                }),
                None,
                "{s:?}"
            );
        }
        let mut r = Recorder::new(view, view, Color::WHITE);
        r.push_space(Space::Fixed);
        r.rect(big, Color::rgb(1, 2, 3));
        assert!(r.gl_hole(3, false, canvas, canvas, Radii::default()));
        r.pop();
        assert_eq!(r.finish().videos[0].backdrop, 0x0102_03FF);
        // Opaco, da igual lo que haya debajo.
        let mut r = Recorder::new(view, view, Color::rgba(0, 0, 0, 0));
        assert!(!r.gl_hole(3, false, canvas, canvas, Radii::default()));
        assert!(r.gl_hole(4, true, canvas, canvas, Radii::default()));
        assert_eq!(r.finish().videos[0].backdrop, 0);
    }

    /// Cada lienzo dice cuantos de los videos que se nombran van debajo (en el orden de la
    /// pagina): uno pintado entre dos videos, encima del primero y debajo del segundo. Un video que
    /// no se ve no cuenta. Uno con alfa encima de un video no va como capa (lo de debajo no es un
    /// color liso).
    #[test]
    fn gl_layers_know_the_videos_below() {
        let view = Rect::new(0.0, 0.0, 100.0, 100.0);
        let mut r = Recorder::new(view, view, Color::WHITE);
        let a = Rect::new(0.0, 0.0, 50.0, 50.0);
        let hidden = Rect::new(500.0, 500.0, 10.0, 10.0);
        assert!(r.hole(1, a, a, Radii::default()));
        assert!(r.hole(9, hidden, hidden, Radii::default()));
        assert!(r.gl_hole(3, true, a, a, Radii::default()));
        assert!(r.hole(2, a, a, Radii::default()));
        assert!(!r.gl_hole(5, false, a, a, Radii::default()));
        let b = Rect::new(60.0, 60.0, 30.0, 30.0);
        assert!(r.gl_hole(4, false, b, b, Radii::default()));
        let mut c = crate::compose::Composer::default();
        let rec = r.finish();
        let mut frame = crate::compose::Frame::still(rec.list, 100, 100);
        frame.videos = rec.videos;
        c.commit(std::sync::Arc::new(frame), None, std::time::Instant::now());
        assert_eq!(c.videos().iter().map(|v| v.player).collect::<Vec<_>>(), [1, 2]);
        let gl: Vec<_> = c.gl_layers().iter().map(|l| (l.ctx, l.after, l.backdrop)).collect();
        assert_eq!(gl, [(3, 1, 0), (4, 2, 0xFFFF_FFFF)]);
    }

    #[test]
    fn unchanged_is_clean() {
        let a = boxes(&[(0.0, 0.0, RED), (50.0, 50.0, RED)]);
        assert!(damage(&a, &a, (0, 0), AREA).is_empty());
    }

    #[test]
    fn only_the_changed_item() {
        let a = boxes(&[(0.0, 0.0, RED), (50.0, 50.0, RED), (80.0, 0.0, RED)]);
        let b = boxes(&[(0.0, 0.0, RED), (50.0, 50.0, Color::BLACK), (80.0, 0.0, RED)]);
        assert_eq!(damage(&a, &b, (0, 0), AREA), vec![IRect::new(49, 49, 12, 12)]);
        let c = boxes(&[(0.0, 0.0, RED), (80.0, 0.0, RED)]);
        assert_eq!(damage(&a, &c, (0, 0), AREA), vec![IRect::new(49, 49, 12, 12)]);
    }

    #[test]
    fn scrolled_content_is_clean_and_fixed_is_not() {
        let a = boxes(&[(0.0, 50.0, RED), (80.0, 0.0, Color::BLACK)]);
        let b = boxes(&[(0.0, 30.0, RED), (80.0, 0.0, Color::BLACK)]);
        let d = damage(&a, &b, (0, -20), AREA);
        assert_eq!(d.len(), 1, "{d:?}");
        assert!(d[0].x == 79 && d[0].contains(&IRect::new(80, 0, 10, 10)));
    }

    #[test]
    fn clip_change_damages_content() {
        let make = |w: f32| {
            let mut r = Recorder::new(Rect::new(0.0, 0.0, 100.0, 100.0), Rect::new(0.0, 0.0, 100.0, 100.0), Color::WHITE);
            r.push_clip(Rect::new(0.0, 0.0, w, 50.0), Radii::default());
            r.rect(Rect::new(0.0, 0.0, 90.0, 10.0), RED);
            r.pop();
            r.finish().marks
        };
        assert!(!damage(&make(50.0), &make(60.0), (0, 0), AREA).is_empty());
        assert!(damage(&make(50.0), &make(50.0), (0, 0), AREA).is_empty());
    }

    #[test]
    fn zones_are_bounded() {
        let mut z = Zones::default();
        for i in 0..200 {
            z.add(IRect::new((i * 37) % 1000, (i * 91) % 1000, 5, 5));
        }
        assert!(z.0.len() <= MAX_ZONES);
    }
}
