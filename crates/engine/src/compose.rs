//! Composicion de fotogramas a partir de una lista ya grabada.
//!
//! El hilo de la pagina graba de vez en cuando un [`Frame`]: una lista de dibujo que abarca
//! varios viewports, con sus marcas y con la regla que sigue cada grupo que no se mueve con el
//! documento. Un [`Composer`] la presenta con el desplazamiento que haga falta: anima la rueda,
//! decide que pixeles se aprovechan y que zonas hay que repintar. No necesita a la pagina, asi
//! que el desplazamiento sigue siendo fluido aunque un script la tenga ocupada.
//!
//! Solo se compone asi el desplazamiento del documento. El de las cajas con barra propia, y el
//! de las paginas con fondos fijos o `sticky` dentro de transformaciones, lo hace la pagina.
//!
//! El desplazamiento tiene dos duenos. Las ordenes de la pagina (scripts, teclado, anclas)
//! llevan un numero creciente; el compositor adopta la ultima y, al informar de donde esta,
//! repite su numero, de modo que la pagina descarta los avisos anteriores a su orden.

use crate::display::{Mark, Slot, Zones, damage};
use rsm_gfx::{DisplayList, IRect, Point};
use rsm_layout::Sticky;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Duracion de la animacion de la rueda: milisegundos por pixel CSS, y sus limites.
const WHEEL_MS_PER_PX: f32 = 1.5;
const WHEEL_MIN: f32 = 200.0;
const WHEEL_MAX: f32 = 500.0;
/// Primer y segundo punto de control de su curva: arranque rapido y frenada larga.
const CURVE_X1: f32 = 0.25;

/// Pixeles alrededor de un fondo con filtro que pueden influir en el.
const BACKDROP_REACH: i32 = 128;

/// Regla que sigue un grupo de la lista cuando se desplaza el documento.
#[derive(Clone, Copy, Debug, PartialEq)]
pub(crate) enum Space {
    /// Se mueve con el.
    Document,
    Fixed,
    /// `position: sticky`; el numero son los pixeles fisicos por px CSS.
    Sticky(Sticky, f32),
    /// Pulgar de una barra: si es la vertical, donde estaba al grabar y pixeles que avanza por
    /// pixel desplazado.
    Thumb(bool, f32, f32),
}

/// `PushTransform` de la lista cuya traslacion depende del desplazamiento.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Move {
    pub item: u32,
    pub space: u16,
    pub parent: u16,
}

/// Zona donde la rueda es cosa de la pagina, donde estaba al grabar.
#[derive(Clone, Copy, Debug)]
pub(crate) struct OwnWheel {
    pub rect: IRect,
    pub space: Space,
    /// Ejes de los que se ocupa: (horizontal, vertical).
    pub axes: (bool, bool),
    /// Hay un oyente que puede cancelarla.
    pub listener: bool,
}

/// Desplazamiento que pide la pagina.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct ScrollOrder {
    pub serial: u32,
    /// Destino en pixeles fisicos.
    pub to: (f32, f32),
    /// Animado durante ese tiempo.
    pub glide: Option<Duration>,
    /// Lo que avanza, si viene de la rueda o el teclado: cuenta desde donde vaya a parar el
    /// compositor, que puede ir por delante de lo que sabe la pagina.
    pub by: Option<(f32, f32)>,
}

/// Lo que grabo la pagina. Las medidas son pixeles fisicos.
pub struct Frame {
    pub list: Arc<DisplayList>,
    pub width: u32,
    pub height: u32,
    pub(crate) marks: Vec<Mark>,
    /// Huecos de los marcos del documento.
    pub(crate) slots: Vec<Slot>,
    pub(crate) spaces: Vec<Space>,
    pub(crate) moves: Vec<Move>,
    /// Desplazamiento con el que se grabo.
    pub(crate) scroll: (f32, f32),
    /// Posiciones alcanzables: (minima, maxima) de cada eje.
    pub(crate) range: [(f32, f32); 2],
    /// Parte del viewport que se desplaza: todo menos las barras.
    pub(crate) area: IRect,
    /// Zona que abarca la lista, en las coordenadas del viewport al grabar.
    pub(crate) cover: IRect,
    /// Solo la pagina puede desplazar.
    pub(crate) rigid: bool,
    pub(crate) own_wheel: Vec<OwnWheel>,
    /// Huecos por los que se ven videos.
    pub(crate) videos: Vec<crate::display::Hole>,
    /// Pixeles fisicos por px CSS.
    pub(crate) scale: f32,
    pub(crate) reduced_motion: bool,
}

impl Frame {
    /// Una lista cualquiera, sin nada que permita reutilizar pixeles ni desplazarla: cada una
    /// se pinta entera.
    pub fn still(list: Arc<DisplayList>, width: u32, height: u32) -> Frame {
        let full = IRect::new(0, 0, width as i32, height as i32);
        Frame {
            list,
            width,
            height,
            marks: Vec::new(),
            slots: Vec::new(),
            spaces: Vec::new(),
            moves: Vec::new(),
            scroll: (0.0, 0.0),
            range: [(0.0, 0.0); 2],
            area: full,
            cover: full,
            rigid: true,
            own_wheel: Vec::new(),
            videos: Vec::new(),
            scale: 1.0,
            reduced_motion: false,
        }
    }

    /// No hay marcas que digan que ocupa cada elemento.
    fn unmarked(&self) -> bool {
        self.marks.is_empty() && !self.list.items.is_empty()
    }

    /// Memoria aproximada de las marcas y de los elementos, sin glifos ni imagenes.
    pub fn memory(&self) -> usize {
        let images: usize = self.list.images.iter().map(|i| i.bytes()).sum();
        self.marks.capacity() * size_of::<Mark>() + self.list.bytes().saturating_sub(images)
    }

    /// Cuanto se mueve un espacio respecto a como se grabo, con el desplazamiento `at`.
    fn shift(&self, space: u16, at: (f32, f32)) -> (i32, i32) {
        self.follow(self.spaces.get(usize::from(space)).unwrap_or(&Space::Document), at)
    }

    fn follow(&self, space: &Space, at: (f32, f32)) -> (i32, i32) {
        let from = self.scroll;
        let r = |v: f32| v.round() as i32;
        let doc = (r(from.0 - at.0), r(from.1 - at.1));
        match space {
            Space::Document => doc,
            Space::Fixed => (0, 0),
            Space::Thumb(true, p, k) => (0, r(p + (at.1 - from.1) * k) - r(*p)),
            Space::Thumb(false, p, k) => (r(p + (at.0 - from.0) * k) - r(*p), 0),
            Space::Sticky(s, k) => {
                let d = |a: &rsm_layout::StickyAxis, to: f32, from: f32| r((a.at(to / k) - a.at(from / k)) * k);
                (doc.0 + d(&s.x, at.0, from.0), doc.1 + d(&s.y, at.1, from.1))
            }
        }
    }

    fn clamp(&self, at: (f32, f32)) -> (f32, f32) {
        let f = |v: f32, r: (f32, f32)| v.clamp(r.0, r.1.max(r.0));
        (f(at.0, self.range[0]), f(at.1, self.range[1]))
    }

    /// La lista abarca lo que se ve con ese desplazamiento.
    pub(crate) fn covers(&self, at: (f32, f32), margin: f32) -> bool {
        let one = |to: f32, from: f32, (lo, hi): (f32, f32), len: i32, (a, b): (i32, i32)| {
            let reach = |v: f32| v.clamp(lo, hi.max(lo)) - from;
            reach(to - margin) >= a as f32 - 1.0 && reach(to + margin) + len as f32 <= b as f32 + 1.0
        };
        let (c, a) = (self.cover, self.area);
        one(at.0, self.scroll.0, self.range[0], a.right(), (c.x, c.right())) && one(at.1, self.scroll.1, self.range[1], a.bottom(), (c.y, c.bottom()))
    }
}

struct Glide {
    from: (f32, f32),
    to: (f32, f32),
    start: Instant,
    time: Duration,
    /// Pendiente inicial de la curva en cada eje, para enlazar con el movimiento anterior.
    slope: (f32, f32),
}

/// Curva de Bezier cubica con extremos (0, 0) y (1, 1): valor y pendiente en `x`.
fn bezier(x: f32, (x1, y1): (f32, f32), (x2, y2): (f32, f32)) -> (f32, f32) {
    let at = |t: f32, a: f32, b: f32| 3.0 * (1.0 - t) * (1.0 - t) * t * a + 3.0 * (1.0 - t) * t * t * b + t * t * t;
    let slope = |t: f32, a: f32, b: f32| 3.0 * (1.0 - t) * (1.0 - t) * a + 6.0 * (1.0 - t) * t * (b - a) + 3.0 * t * t * (1.0 - b);
    let (mut lo, mut hi) = (0.0f32, 1.0f32);
    for _ in 0..24 {
        let mid = (lo + hi) / 2.0;
        if at(mid, x1, x2) < x { lo = mid } else { hi = mid }
    }
    let t = (lo + hi) / 2.0;
    (at(t, y1, y2), slope(t, y1, y2) / slope(t, x1, x2).max(1e-3))
}

impl Glide {
    /// Posicion y velocidad (px/s) en un instante, y si ya acabo.
    fn at(&self, now: Instant) -> ((f32, f32), (f32, f32), bool) {
        let time = self.time.as_secs_f32().max(1e-3);
        let t = now.saturating_duration_since(self.start).as_secs_f32() / time;
        if t >= 1.0 {
            return (self.to, (0.0, 0.0), true);
        }
        let axis = |from: f32, to: f32, slope: f32| {
            let (v, s) = bezier(t, (CURVE_X1, CURVE_X1 * slope), (0.0, 1.0));
            (from + (to - from) * v, (to - from) * s / time)
        };
        let (x, y) = (axis(self.from.0, self.to.0, self.slope.0), axis(self.from.1, self.to.1, self.slope.1));
        ((x.0, y.0), (x.1, y.1), false)
    }
}

/// Donde queda un marco del documento en lo que se muestra, en pixeles de la superficie.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct PlacedFrame {
    pub key: u32,
    /// Caja de contenido; puede salirse de la superficie.
    pub rect: IRect,
    /// Parte que dejan ver los recortes de sus ancestros.
    pub clip: IRect,
    /// Zonas en las que el documento pinta por encima del marco.
    pub covers: Vec<IRect>,
}

/// Zonas que tapan un marco que se detallan una a una; con mas, se unen en una sola.
const MAX_COVERS: usize = 32;

/// Como obtener el siguiente fotograma a partir del anterior.
pub struct Composition {
    pub frame: Arc<Frame>,
    /// Traslacion de la lista entera.
    pub origin: Point,
    /// Traslacion de cada grupo movil de la lista (ver [`rsm_gfx::Part`]).
    pub moves: Vec<(u32, Point)>,
    /// Elementos de la lista que quedan fuera de lo danado.
    pub skip: Vec<(u32, u32)>,
    /// Desplazamiento (dx, dy, zona) de los pixeles anteriores, antes de pintar.
    pub scroll: Option<(i32, i32, IRect)>,
    /// Zonas que hay que repintar. Nunca vacio.
    pub damage: Vec<IRect>,
}

/// Video que el anfitrion compone por debajo de la pagina, donde esta es transparente.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct VideoLayer {
    /// Reproductor, como en [`crate::host::Host::media_open`].
    pub player: u32,
    /// Donde va el fotograma entero, en pixeles del viewport.
    pub dest: IRect,
    /// Parte del viewport en la que puede verse.
    pub area: IRect,
}

/// Lienzo WebGL que el anfitrion compone por debajo de la pagina, donde esta es transparente.
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct GlPlace {
    /// Contexto, el de `WebGlBackend::layer`.
    pub ctx: u32,
    /// Donde va la imagen entera, en pixeles del viewport.
    pub dest: IRect,
    /// Parte del viewport en la que puede verse.
    pub area: IRect,
    /// Color liso que la pagina tiene debajo (RGBA, `0xRRGGBBFF`) si el lienzo tiene alfa; 0 si
    /// es opaco.
    pub backdrop: u32,
    /// Cuantos de los videos ([`Composer::videos`]) van debajo.
    pub after: u8,
}

impl Composition {
    /// Anade lo que cambio despues, cuando esta composicion aun no se ha pintado.
    pub(crate) fn merge(&mut self, next: Composition) {
        if let Some((dx, dy, a)) = next.scroll {
            self.damage = self.damage.iter().map(|r| r.intersect(&a).translate(dx, dy).union(r)).collect();
            self.scroll = Some(self.scroll.map_or((dx, dy, a), |s| (s.0 + dx, s.1 + dy, a)));
        }
        self.damage.extend(next.damage);
        (self.frame, self.origin, self.moves, self.skip) = (next.frame, next.origin, next.moves, Vec::new());
    }
}

/// Estado de lo que se muestra de una pagina.
#[derive(Default)]
pub struct Composer {
    frame: Option<Arc<Frame>>,
    at: (f32, f32),
    glide: Option<Glide>,
    /// Ultima orden de la pagina ya atendida.
    serial: u32,
    /// Lo que corresponde a los pixeles que ya se entregaron.
    shown: Option<(Arc<Frame>, (f32, f32))>,
}

impl Composer {
    /// Adopta lo ultimo que grabo la pagina.
    pub fn commit(&mut self, frame: Arc<Frame>, order: Option<ScrollOrder>, now: Instant) {
        self.frame = Some(frame);
        if let Some(o) = order {
            self.order(o, now);
        }
        // El documento pudo encoger.
        if let Some(f) = &self.frame {
            self.at = f.clamp(self.at);
            if let Some(g) = &mut self.glide {
                g.to = f.clamp(g.to);
            }
        }
    }

    pub fn order(&mut self, o: ScrollOrder, now: Instant) {
        if o.serial == self.serial {
            return;
        }
        self.serial = o.serial;
        if let Some(by) = o.by.filter(|_| self.frame.is_some()) {
            return self.push(by, o.glide.is_some(), now);
        }
        self.glide = None;
        let to = self.frame.as_ref().map_or(o.to, |f| f.clamp(o.to));
        match o.glide {
            Some(time) => self.glide = Some(Glide { from: self.at, to, start: now, time, slope: (0.0, 0.0) }),
            None => self.at = to,
        }
    }

    /// Olvida los pixeles anteriores: lo siguiente se pinta entero.
    pub fn forget(&mut self) {
        self.shown = None;
    }

    /// Otro documento: ni la lista ni el desplazamiento valen.
    pub fn reset(&mut self) {
        *self = Self::default();
    }

    /// Desplazamiento actual en pixeles fisicos y la ultima orden que refleja.
    pub fn position(&self) -> ((f32, f32), u32) {
        (self.at, self.serial)
    }

    /// Videos de lo ultimo grabado, donde quedan con el desplazamiento actual.
    pub fn videos(&self) -> Vec<VideoLayer> {
        self.holes(false)
    }

    /// Lienzos WebGL de lo ultimo grabado, donde quedan con el desplazamiento actual, cada uno
    /// con los videos de [`Self::videos`] que tiene debajo.
    pub fn gl_layers(&self) -> Vec<GlPlace> {
        let mut out = Vec::new();
        let mut videos = 0u8;
        for (h, l) in self.placed() {
            if !h.gl {
                videos = videos.saturating_add(1);
            } else {
                out.push(GlPlace { ctx: l.player, dest: l.dest, area: l.area, backdrop: h.backdrop, after: videos });
            }
        }
        out
    }

    fn holes(&self, gl: bool) -> Vec<VideoLayer> {
        self.placed().filter(|(h, _)| h.gl == gl).map(|(_, l)| l).collect()
    }

    /// Huecos que se ven, en el orden de la pagina, con su sitio actual.
    fn placed(&self) -> impl Iterator<Item = (&crate::display::Hole, VideoLayer)> {
        self.frame.iter().flat_map(move |f| {
            let full = IRect::new(0, 0, f.width as i32, f.height as i32);
            f.videos.iter().filter_map(move |h| {
                let d = f.shift(h.space, self.at);
                let area = h.area.translate(d.0, d.1).intersect(&full);
                let dest = h.dest.round_out().translate(d.0, d.1);
                // Desplazado puede quedar fuera de lo que el navegador acepta: no se nombra.
                (!area.is_empty() && crate::display::hole_fits(&dest)).then_some((h, VideoLayer { player: h.player, dest, area }))
            })
        })
    }

    /// Tamano del viewport para el que se grabo lo ultimo.
    pub fn size(&self) -> Option<(u32, u32)> {
        self.frame.as_ref().map(|f| (f.width, f.height))
    }

    pub(crate) fn has_shown(&self) -> bool {
        self.shown.is_some()
    }

    pub fn gliding(&self) -> bool {
        self.glide.is_some()
    }

    /// Si en (`x`, `y`) hay un oyente que puede cancelar la rueda.
    pub fn wheel_listener(&self, x: i32, y: i32) -> bool {
        self.frame.as_ref().is_some_and(|f| {
            f.own_wheel.iter().filter(|o| o.listener).any(|o| {
                let d = f.follow(&o.space, self.at);
                o.rect.translate(d.0, d.1).contains(&IRect::new(x, y, 1, 1))
            })
        })
    }

    /// La rueda giro sobre (`x`, `y`): `by` son pixeles fisicos hacia abajo y a la derecha.
    /// Devuelve `false` si le toca a la pagina.
    pub fn wheel(&mut self, x: i32, y: i32, by: (f32, f32), smooth: bool, now: Instant) -> bool {
        let Some(f) = self.frame.clone() else { return false };
        let inside = |o: &OwnWheel| {
            let d = f.follow(&o.space, self.at);
            let mine = (o.axes.0 && by.0 != 0.0) || (o.axes.1 && by.1 != 0.0);
            mine && o.rect.translate(d.0, d.1).contains(&IRect::new(x, y, 1, 1))
        };
        if f.rigid || f.own_wheel.iter().any(inside) {
            return false;
        }
        self.push(by, smooth && !f.reduced_motion, now);
        true
    }

    /// Suma `by` al destino actual.
    fn push(&mut self, by: (f32, f32), smooth: bool, now: Instant) {
        let Some(f) = self.frame.clone() else { return };
        let (from, speed) = match &self.glide {
            Some(g) => {
                let (at, speed, _) = g.at(now);
                (f.clamp(at), speed)
            }
            None => (self.at, (0.0, 0.0)),
        };
        let base = self.glide.as_ref().map_or(self.at, |g| g.to);
        let to = f.clamp((base.0 + by.0, base.1 + by.1));
        if !smooth {
            self.glide = None;
            self.at = f.clamp((self.at.0 + by.0, self.at.1 + by.1));
            return;
        }
        let d = (to.0 - from.0, to.1 - from.1);
        if d == (0.0, 0.0) {
            return;
        }
        let ms = (d.0.abs().max(d.1.abs()) / f.scale * WHEEL_MS_PER_PX).clamp(WHEEL_MIN, WHEEL_MAX);
        // Al encadenar muescas se conserva la velocidad: si no, cada una frenaria en seco.
        let slope = |v: f32, d: f32| if d == 0.0 { 0.0 } else { (v * ms / 1000.0 / d).clamp(0.0, 4.0) };
        self.glide = Some(Glide { from, to, start: now, time: Duration::from_secs_f32(ms / 1000.0), slope: (slope(speed.0, d.0), slope(speed.1, d.1)) });
    }

    /// Avanza la animacion del desplazamiento.
    pub fn animate(&mut self, now: Instant) {
        let Some(g) = &self.glide else { return };
        let (at, _, done) = g.at(now);
        self.at = self.frame.as_ref().map_or(at, |f| f.clamp((at.0.round(), at.1.round())));
        if done {
            self.glide = None;
        }
    }

    /// Hay algo que mostrar que no se haya entregado.
    pub fn dirty(&self) -> bool {
        match (&self.frame, &self.shown) {
            (None, _) => false,
            (Some(_), None) => true,
            (Some(f), Some((s, at))) => !Arc::ptr_eq(f, s) || *at != self.at,
        }
    }

    /// Marcos del documento con el desplazamiento actual. Lo que el documento pinta despues
    /// de un marco lo tapa: el anfitrion no debe mostrar ni dar entrada al marco en esas zonas.
    pub fn frames(&self) -> Vec<PlacedFrame> {
        let Some(f) = self.frame.as_ref().filter(|f| !f.slots.is_empty()) else { return Vec::new() };
        let shifts: Vec<(i32, i32)> = (0..f.spaces.len()).map(|s| f.shift(s as u16, self.at)).collect();
        let of = |s: u16| shifts.get(usize::from(s)).copied().unwrap_or_default();
        let full = IRect::new(0, 0, f.width as i32, f.height as i32);
        let place = |s: &Slot| {
            let d = of(s.space);
            let rect = s.rect.translate(d.0, d.1);
            let clip = s.clip.translate(d.0, d.1).intersect(&full);
            let mut covers: Vec<IRect> = Vec::new();
            if !clip.is_empty() {
                for m in f.marks.iter().skip(s.mark as usize) {
                    let d = of(m.space);
                    let b = m.bounds.translate(d.0, d.1).intersect(&clip);
                    if b.is_empty() || covers.iter().any(|c| c.contains(&b)) {
                        continue;
                    }
                    covers.retain(|c| !b.contains(c));
                    covers.push(b);
                }
                if covers.len() > MAX_COVERS {
                    covers = vec![covers.iter().skip(1).fold(covers[0], |a, b| a.union(b))];
                }
            }
            PlacedFrame { key: s.key, rect, clip, covers }
        };
        f.slots.iter().map(place).collect()
    }

    /// Prepara el siguiente fotograma, que a partir de aqui se da por mostrado. `None` si no
    /// cambia ningun pixel.
    pub fn compose(&mut self) -> Option<Composition> {
        let f = self.frame.clone()?;
        let full = IRect::new(0, 0, f.width as i32, f.height as i32);
        let shown = self.shown.replace((f.clone(), self.at));
        let (scroll, mut zones) = match &shown {
            Some((old, at))
                if (old.width, old.height, old.area) == (f.width, f.height, f.area)
                    && !f.unmarked()
                    && !old.unmarked()
                    && old.list.background == f.list.background =>
            {
                changes(old, *at, &f, self.at, full)
            }
            _ => (None, vec![full]),
        };
        zones = zones.iter().map(|z| z.intersect(&full)).filter(|z| !z.is_empty()).collect();
        if zones.is_empty() && scroll.is_none() {
            return None;
        }
        let shifts: Vec<(i32, i32)> = (0..f.spaces.len()).map(|s| f.shift(s as u16, self.at)).collect();
        let of = |s: u16| shifts.get(usize::from(s)).copied().unwrap_or_default();
        let mut moves: Vec<(u32, Point)> = Vec::with_capacity(f.moves.len() + 1);
        for m in &f.moves {
            let (a, b) = (of(m.space), of(m.parent));
            moves.push((m.item, Point::new((a.0 - b.0) as f32, (a.1 - b.1) as f32)));
        }
        // Un fondo con filtro que se repinta necesita tambien lo que tiene alrededor.
        let around: Vec<IRect> = f
            .marks
            .iter()
            .filter(|m| m.backdrop)
            .map(|m| (m.bounds, of(m.space)))
            .map(|(b, d)| b.translate(d.0, d.1))
            .filter(|b| zones.iter().any(|z| z.intersects(b)))
            .map(|b| b.inflate(BACKDROP_REACH))
            .collect();
        let mut skip: Vec<(u32, u32)> = Vec::new();
        for m in &f.marks {
            let d = of(m.space);
            let b = m.bounds.translate(d.0, d.1);
            if zones.iter().chain(&around).any(|z| z.intersects(&b)) {
                continue;
            }
            match skip.last_mut() {
                Some(s) if s.1 == m.items.0 => s.1 = m.items.1,
                _ => skip.push(m.items),
            }
        }
        let d = of(0);
        Some(Composition { frame: f, origin: Point::new(d.0 as f32, d.1 as f32), moves, skip, scroll, damage: zones })
    }
}

/// Marcas de un fotograma tal como quedan en pantalla.
fn placed(f: &Frame, at: (f32, f32), keep: impl Fn(&IRect) -> bool) -> Vec<Mark> {
    let shifts: Vec<(i32, i32)> = (0..f.spaces.len()).map(|s| f.shift(s as u16, at)).collect();
    let one = |m: &Mark| {
        let d = shifts.get(usize::from(m.space)).copied().unwrap_or_default();
        let bounds = m.bounds.translate(d.0, d.1);
        keep(&bounds).then_some(Mark { at: (m.at.0 + d.0 as f32, m.at.1 + d.1 as f32), bounds, ..*m })
    };
    f.marks.iter().filter_map(one).collect()
}

/// Desplazamiento de pixeles y zonas que cambian entre dos estados del mismo tamano.
fn changes(old: &Frame, from: (f32, f32), new: &Frame, to: (f32, f32), full: IRect) -> (Option<(i32, i32, IRect)>, Vec<IRect>) {
    let a = new.area;
    let r = |v: f32| v.round() as i32;
    let by = (r(from.0) - r(to.0), r(from.1) - r(to.1));
    if by.0.abs() >= a.w || by.1.abs() >= a.h {
        return (None, vec![full]);
    }
    let same = std::ptr::eq(old, new) || Arc::ptr_eq(&old.list, &new.list);
    if same && by == (0, 0) {
        return (None, Vec::new());
    }
    // Lo que sale de la vista no hace falta borrarlo, y lo que entra ya va en las franjas. Lo
    // que no cabe en la zona desplazada se compara siempre. Las marcas llevan un pixel de margen.
    let visible = |r: &IRect, d: (i32, i32)| r.intersects(&full) && (by == (0, 0) || !a.contains(r) || r.inflate(-1).translate(d.0, d.1).intersects(&a));
    let mut zones = Zones::default();
    if same {
        // Todo lo del documento se mueve con los pixeles: solo importa el resto.
        for (i, _) in new.spaces.iter().enumerate().filter(|s| *s.1 != Space::Document) {
            let (was, is) = (old.shift(i as u16, from), new.shift(i as u16, to));
            if (is.0 - was.0, is.1 - was.1) == by {
                continue;
            }
            for m in new.marks.iter().filter(|m| usize::from(m.space) == i) {
                let b = m.bounds.translate(was.0, was.1);
                let moved = b.translate(by.0, by.1);
                zones.add(if a.contains(&b) { moved } else { moved.union(&b) }.intersect(&full));
                zones.add(m.bounds.translate(is.0, is.1).intersect(&full));
            }
        }
    } else {
        let before = placed(old, from, |r| visible(r, by));
        let after = placed(new, to, |r| visible(r, (-by.0, -by.1)));
        for z in damage(&before, &after, by, a) {
            zones.add(z.intersect(&full));
        }
        // Si se habia llegado mas alla de lo grabado, ahi solo habia fondo.
        let d = old.shift(0, from);
        let c = old.cover.translate(d.0 + by.0, d.1 + by.1);
        for gap in [
            IRect::from_ltrb(a.x, a.y, a.right(), c.y),
            IRect::from_ltrb(a.x, c.bottom(), a.right(), a.bottom()),
            IRect::from_ltrb(a.x, a.y, c.x, a.bottom()),
            IRect::from_ltrb(c.right(), a.y, a.right(), a.bottom()),
        ] {
            zones.add(gap.intersect(&a));
        }
    }
    if by == (0, 0) {
        return (None, zones.0);
    }
    // Lo que asoma por el borde hacia el que se desplaza.
    let strips = [
        IRect::from_ltrb(a.x, a.y, a.right(), a.y + by.1.max(0)),
        IRect::from_ltrb(a.x, a.bottom() + by.1.min(0), a.right(), a.bottom()),
        IRect::from_ltrb(a.x, a.y, a.x + by.0.max(0), a.bottom()),
        IRect::from_ltrb(a.right() + by.0.min(0), a.y, a.right(), a.bottom()),
    ];
    strips.into_iter().for_each(|r| zones.add(r));
    (Some((by.0, by.1, a)), zones.0)
}
