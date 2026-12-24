//! Estado de una pasada de layout y calculo de tamanos comun a todos los modos.
//!
//! La recursion baja siempre por el arbol de cajas, cuya profundidad esta acotada por
//! [`crate::limits::MAX_BOX_DEPTH`].

use crate::NaturalSize;
use crate::classify::is_scroller;
use crate::fragment::{Constraint, Extra, Frag, Link, Store};
use crate::geom::{Rect, Sides, snap, snap_up};
use crate::grid_place::SubAxis;
use crate::text::{FontStyleInfo, TextCtx};
use crate::tree::{Cache, Kind, Tree, flag::*};
use rsm_css::ComputedStyle;
use rsm_css::values::*;
use rsm_dom::Document;
use std::rc::Rc;

/// Cifras de una pasada.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct LayoutStats {
    /// Cajas creadas.
    pub boxes: usize,
    /// Contextos en linea a los que se dio forma.
    pub shaped: usize,
    /// Cajas colocadas sin reutilizar una medida anterior.
    pub laid_out: usize,
    /// Medidas reutilizadas.
    pub reused: usize,
    /// Segmentos que examino el corte de lineas, contando cada repeticion: mide el trabajo de
    /// partir en lineas sin depender del reloj.
    pub line_steps: usize,
    /// Estilos de elementos comparados con los de la pasada anterior para ver que cambio.
    pub compared: usize,
}

pub(crate) struct Engine<'a> {
    pub t: &'a mut Tree,
    pub f: &'a mut Store,
    pub doc: &'a Document,
    pub text: &'a mut TextCtx,
    pub vw: f32,
    pub vh: f32,
    /// Ancho de las barras de desplazamiento.
    pub bar: f32,
    pub quirks: bool,
    /// Los dos modos quirks calculan el alto de linea de otra forma.
    pub line_quirks: bool,
    /// En quirks, el alto que `<html>` ofrece a un `<body>` que lo llena.
    pub root_fill: f32,
    /// Barras del viewport de la pasada anterior si su contenido las pedia de sobra, o (0, 0).
    pub kept_bars: (f32, f32),
    /// Colocaciones a partir de las que cada caja se conforma con una medida que ya tenga y
    /// `overflow: auto` deja de repetir la suya. Solo lo alcanzan anidamientos patologicos.
    pub budget: usize,
    pub stats: LayoutStats,
    /// Ejes (filas, columnas) que cada subrejilla toma de la rejilla que la contiene.
    pub subs: std::collections::HashMap<u32, (Option<SubAxis>, Option<SubAxis>)>,
}

/// Margenes por lado; `None` es `auto`.
#[derive(Clone, Copy, Debug, Default)]
pub(crate) struct Margins {
    pub t: Option<f32>,
    pub r: Option<f32>,
    pub b: Option<f32>,
    pub l: Option<f32>,
}

impl Margins {
    pub fn used(&self) -> Sides {
        Sides { t: self.t.unwrap_or(0.0), r: self.r.unwrap_or(0.0), b: self.b.unwrap_or(0.0), l: self.l.unwrap_or(0.0) }
    }
}

pub(crate) fn margins(st: &ComputedStyle, cb_w: f32) -> Margins {
    let s = &st.surround;
    let m = |l: &AutoLength| l.resolve(cb_w).map(snap);
    Margins { t: m(&s.margin_top), r: m(&s.margin_right), b: m(&s.margin_bottom), l: m(&s.margin_left) }
}

pub(crate) fn padding(st: &ComputedStyle, cb_w: f32) -> Sides {
    let s = &st.surround;
    let p = |l: &rsm_css::LengthPercentage| snap(l.resolve_non_negative(cb_w));
    Sides { t: p(&s.padding_top), r: p(&s.padding_right), b: p(&s.padding_bottom), l: p(&s.padding_left) }
}

/// Anchos de borde como los usa Chrome: enteros, con un minimo de 1 px si no son cero.
pub(crate) fn style_border(st: &ComputedStyle) -> Sides {
    let s = &st.surround;
    let w = |v: f32| {
        if v > 0.0 && v < 1.0 { 1.0 } else { snap(v).floor() }
    };
    Sides { t: w(s.border_top_width.0), r: w(s.border_right_width.0), b: w(s.border_bottom_width.0), l: w(s.border_left_width.0) }
}

pub(crate) fn rtl(st: &ComputedStyle) -> bool {
    st.text.direction == Direction::Rtl
}

/// Proporcion ancho/alto preferida de una caja no reemplazada.
pub(crate) fn ratio_of(st: &ComputedStyle) -> Option<f32> {
    st.layout.aspect_ratio.value()
}

/// Los tamanos intrinsecos de la caja no dependen de su contenido en cada eje.
pub(crate) fn contained(st: &ComputedStyle) -> (bool, bool) {
    let c = containment(st);
    (c.any(Contain::SIZE | Contain::INLINE_SIZE), c.any(Contain::SIZE))
}

/// Las contenciones de un elemento: las de `contain` y las que traen `container-type` y
/// `content-visibility` (lo oculto ademas no cuenta para su tamano).
pub(crate) fn containment(st: &ComputedStyle) -> Contain {
    let l = &st.layout;
    let mut c = l.contain.0;
    match l.container_type {
        ContainerType::Normal => {}
        ContainerType::InlineSize => c |= Contain::INLINE_SIZE,
        ContainerType::Size => c |= Contain::SIZE,
    }
    let inside = Contain::LAYOUT | Contain::STYLE | Contain::PAINT;
    match l.content_visibility {
        ContentVisibility::Visible => {}
        ContentVisibility::Auto => c |= inside,
        ContentVisibility::Hidden => c |= inside | Contain::SIZE,
    }
    // Sin caja propia no hay contencion, y las partes internas de una tabla solo admiten
    // algunas (CSS Containment 2, 3).
    use Display as D;
    match l.display {
        D::None | D::Contents => c = 0,
        D::TableRow | D::TableRowGroup | D::TableHeaderGroup | D::TableFooterGroup | D::TableColumn | D::TableColumnGroup | D::RubyText => {
            c &= Contain::STYLE;
        }
        D::Table | D::InlineTable | D::TableCell => c &= !(Contain::SIZE | Contain::INLINE_SIZE),
        _ => {}
    }
    Contain(c)
}

/// Tamano del contenido de una caja con contencion de tamano (`contain-intrinsic-*`).
pub(crate) fn intrinsic_size(st: &ComputedStyle) -> (f32, f32) {
    let px = |v: &ContainIntrinsic| v.size.map_or(0.0, |l| l.0);
    (px(&st.rare_box.contain_intrinsic_width), px(&st.rare_box.contain_intrinsic_height))
}

impl Engine<'_> {
    pub fn st(&self, b: u32) -> Rc<ComputedStyle> {
        self.t.b(b).style.clone()
    }

    pub fn font(&mut self, st: &ComputedStyle) -> Rc<FontStyleInfo> {
        self.text.style(&st.font, self.t.lang.as_deref())
    }

    pub fn border(&self, b: u32) -> Sides {
        if let Some(s) = self.t.borders.get(&b) {
            return *s;
        }
        let x = self.t.b(b);
        if matches!(x.kind, Kind::Row | Kind::RowGroup | Kind::Col | Kind::ColGroup) {
            return Sides::default();
        }
        style_border(&x.style)
    }

    /// Borde mas relleno.
    pub fn edges(&self, b: u32, cb_w: f32) -> Sides {
        let x = self.t.b(b);
        if matches!(x.kind, Kind::Row | Kind::RowGroup) {
            return Sides::default();
        }
        let collapsed = x.kind == Kind::Table && x.style.inherited.border_collapse == BorderCollapse::Collapse;
        self.border(b) + if collapsed { Sides::default() } else { padding(&x.style, cb_w) }
    }

    /// Desbordamiento efectivo de la caja.
    pub fn overflow(&self, b: u32) -> (Overflow, Overflow) {
        let x = self.t.b(b);
        if x.is(OVERFLOW_TO_VIEWPORT) || x.kind == Kind::Inline {
            return (Overflow::Visible, Overflow::Visible);
        }
        let l = &x.style.layout;
        if x.kind == Kind::Table {
            // Una tabla solo puede recortar, no desplazar su contenido.
            let cut = |o| matches!(o, Overflow::Hidden | Overflow::Clip);
            let o = if cut(l.overflow_x) && cut(l.overflow_y) { Overflow::Clip } else { Overflow::Visible };
            return (o, o);
        }
        (l.overflow_x, l.overflow_y)
    }

    pub fn scrolls(&self, b: u32) -> bool {
        let x = self.t.b(b);
        is_scroller(&x.style) && !x.is(OVERFLOW_TO_VIEWPORT) && x.kind != Kind::Table
    }

    /// `text-align` usado. `rsm-css` ya resuelve `match-parent`; aqui se cubren los estilos
    /// hechos a mano (cajas anonimas) que aun lo lleven.
    pub fn text_align(&self, b: u32) -> TextAlign {
        let mut i = b;
        loop {
            let x = self.t.b(i);
            let a = x.style.text.text_align;
            match a {
                TextAlign::MatchParent if x.parent != crate::tree::NONE => i = x.parent,
                // El inicio es el del elemento del que se toma el valor.
                TextAlign::Start | TextAlign::End if i != b => {
                    let own = rtl(&x.style);
                    return if own == (a == TextAlign::End) { TextAlign::Left } else { TextAlign::Right };
                }
                a => return a,
            }
        }
    }

    /// Barras con las que empieza una caja: las de `overflow: scroll` y el canal que reserva
    /// `scrollbar-gutter: stable` aunque no haga falta desplazar. (`both-edges` aun no reserva el
    /// del otro lado.)
    pub fn initial_gutter(st: &ComputedStyle, o: (Overflow, Overflow), bar: f32) -> (f32, f32) {
        let stable = st.misc.scrollbar_gutter != ScrollbarGutter::Auto && matches!(o.1, Overflow::Hidden | Overflow::Scroll | Overflow::Auto);
        (if o.1 == Overflow::Scroll || stable { bar } else { 0.0 }, if o.0 == Overflow::Scroll { bar } else { 0.0 })
    }

    pub fn bar_of(&self, st: &ComputedStyle) -> f32 {
        match st.misc.scrollbar_width {
            ScrollbarWidth::Auto => self.bar,
            ScrollbarWidth::Thin => self.bar.min(11.0),
            ScrollbarWidth::None => 0.0,
        }
    }

    // --- Tamanos ---

    /// Longitud de una propiedad de tamano como caja de borde; `extra` es borde y relleno.
    pub fn to_border_box(&self, st: &ComputedStyle, v: f32, extra: f32) -> f32 {
        let v = snap(v);
        if st.layout.box_sizing == BoxSizing::BorderBox { v.max(extra) } else { v + extra }
    }

    pub fn used_length(&mut self, b: u32, s: &Size, cb_w: f32, avail: f32) -> Option<f32> {
        if self.t.b(b).kind == Kind::Table {
            // Sus bordes pueden depender de los de las celdas.
            self.table_model(b);
        }
        let st = self.st(b);
        let extra = self.edges(b, cb_w).hor();
        match s {
            // Chrome solo admite `fit-content()` en las pistas de una rejilla.
            Size::Auto | Size::None | Size::Content | Size::FitContentLimit(_) => None,
            Size::MinContent => Some(self.content_widths(b, cb_w).0),
            Size::MaxContent => Some(self.content_widths(b, cb_w).1),
            Size::FitContent => {
                let (mn, mx) = self.content_widths(b, cb_w);
                Some(mx.min(avail).max(mn))
            }
            Size::Stretch => Some(avail.max(extra)),
            Size::Length(l) => Some(self.to_border_box(&st, l.resolve_non_negative(cb_w), extra)),
        }
    }

    /// Aplica `min-width` y `max-width` a un ancho de caja de borde.
    pub fn clamp_width(&mut self, b: u32, w: f32, cb_w: f32, avail: f32) -> f32 {
        let st = self.st(b);
        let mut w = w;
        if st.layout.max_width != Size::None
            && let Some(m) = self.used_length(b, &st.layout.max_width, cb_w, avail)
        {
            w = w.min(m);
        }
        if st.layout.min_width != Size::Auto
            && let Some(m) = self.used_length(b, &st.layout.min_width, cb_w, avail)
        {
            w = w.max(m);
        }
        w.max(self.edges(b, cb_w).hor())
    }

    /// Alto de una propiedad como caja de borde, si es definido.
    pub fn height_value(&self, b: u32, s: &Size, cb_w: f32, cb_h: Option<f32>) -> Option<f32> {
        let x = self.t.b(b);
        let extra = self.edges(b, cb_w).ver();
        if *s == Size::Stretch {
            let m = margins(&x.style, cb_w).used();
            return cb_h.map(|h| (h - m.ver()).max(extra));
        }
        s.resolve(cb_h).map(|v| self.to_border_box(&x.style, v, extra))
    }

    /// Alto especificado, ya acotado por `min-height` y `max-height`.
    pub fn definite_height(&self, b: u32, cb_w: f32, cb_h: Option<f32>) -> Option<f32> {
        let st = &self.t.b(b).style;
        let h = self.height_value(b, &st.layout.height, cb_w, cb_h)?;
        Some(self.clamp_height(b, h, cb_w, cb_h))
    }

    pub fn clamp_height(&self, b: u32, h: f32, cb_w: f32, cb_h: Option<f32>) -> f32 {
        let l = &self.t.b(b).style.layout;
        let mut h = h;
        if let Some(m) = self.height_value(b, &l.max_height, cb_w, cb_h) {
            h = h.min(m);
        }
        if let Some(m) = self.height_value(b, &l.min_height, cb_w, cb_h) {
            h = h.max(m);
        }
        h.max(self.edges(b, cb_w).ver())
    }

    /// Ancho usado de una caja no reemplazada. `avail` es el ancho de borde que llenaria.
    pub fn used_width(&mut self, b: u32, avail: f32, shrink: bool, cs: (f32, Option<f32>)) -> f32 {
        let (cb_w, cb_h) = cs;
        let st = self.st(b);
        let w = match self.used_length(b, &st.layout.width, cb_w, avail) {
            Some(w) => w,
            None => {
                let by_ratio = match (ratio_of(&st), self.definite_height(b, cb_w, cb_h)) {
                    (Some(r), Some(h)) => Some(self.ratio_width(b, &st, h, r, cb_w)),
                    _ => None,
                };
                match by_ratio {
                    Some(w) => w.max(self.min_if_auto(b, &st)),
                    None if shrink || self.t.b(b).kind == Kind::Table => {
                        let (mn, mx) = self.content_widths(b, cb_w);
                        mx.min(avail).max(mn)
                    }
                    None => avail,
                }
            }
        };
        snap(self.clamp_width(b, w, cb_w, avail))
    }

    /// Como [`Self::min_max`], con el relleno porcentual resuelto contra `cb_w`.
    pub fn content_widths(&mut self, b: u32, cb_w: f32) -> (f32, f32) {
        let (mn, mx) = self.min_max(b);
        let more = self.edges(b, cb_w).hor() - self.edges(b, 0.0).hor();
        (mn + more, mx + more)
    }

    fn min_if_auto(&mut self, b: u32, st: &ComputedStyle) -> f32 {
        let auto = st.layout.min_width == Size::Auto && !is_scroller(st);
        if auto { self.min_max(b).0 } else { 0.0 }
    }

    /// Ancho de borde que corresponde a un alto de borde segun la proporcion preferida.
    pub fn ratio_width(&self, b: u32, st: &ComputedStyle, h: f32, r: f32, cb_w: f32) -> f32 {
        let e = self.edges(b, cb_w);
        let border_box = st.layout.box_sizing == BoxSizing::BorderBox && !st.layout.aspect_ratio.auto;
        if border_box { snap(h * r).max(e.hor()) } else { snap((h - e.ver()).max(0.0) * r) + e.hor() }
    }

    pub fn ratio_height(&self, b: u32, st: &ComputedStyle, w: f32, r: f32, cb_w: f32) -> f32 {
        let e = self.edges(b, cb_w);
        let border_box = st.layout.box_sizing == BoxSizing::BorderBox && !st.layout.aspect_ratio.auto;
        if border_box { snap(w / r).max(e.ver()) } else { snap((w - e.hor()).max(0.0) / r) + e.ver() }
    }

    /// Anchos minimo y maximo de la caja de borde segun su contenido, sin mirar `width`.
    pub fn min_max(&mut self, b: u32) -> (f32, f32) {
        if let Some(m) = self.t.b(b).cache.as_ref().and_then(|c| c.min_max) {
            return m;
        }
        let st = self.st(b);
        let (mn, mx) = match self.t.b(b).kind {
            // Una rejilla contenida sin tamano declarado se mide como vacia: sus pistas
            // explicitas siguen contando.
            Kind::Grid if contained(&st).0 && st.rare_box.contain_intrinsic_width.size.is_none() => self.grid_min_max(b),
            _ if contained(&st).0 => {
                let w = intrinsic_size(&st).0;
                (w, w)
            }
            Kind::Flex => self.flex_min_max(b),
            Kind::Grid => self.grid_min_max(b),
            Kind::Table => self.table_min_max(b, true),
            Kind::Symbol => {
                let w = self.symbol_size(&st).0;
                (w, w)
            }
            Kind::Replaced => {
                let mut w = self.replaced_content(b, None, None).0;
                // Con alto automatico, sus limites pasan al ancho por la proporcion.
                if let Some(r) = self.replaced_ratio(b)
                    && self.height_value(b, &st.layout.height, 0.0, None).is_none()
                {
                    let ver = self.edges(b, 0.0).ver();
                    let by = |s: &Size| self.height_value(b, s, 0.0, None).map(|v| (v - ver).max(0.0) * r);
                    let (lo, hi) = (by(&st.layout.min_height), by(&st.layout.max_height));
                    if let Some(hi) = hi {
                        w = w.min(hi);
                    }
                    if let Some(lo) = lo {
                        w = w.max(lo);
                    }
                }
                (w, w)
            }
            _ => self.block_min_max(b),
        };
        let mut extra = self.edges(b, 0.0).hor();
        if self.scrolls(b) {
            extra += Self::initial_gutter(&st, (st.layout.overflow_x, st.layout.overflow_y), self.bar_of(&st)).0;
        }
        let r = (snap_up(mn) + extra, snap_up(mx.max(mn)) + extra);
        self.t.bm(b).cache.get_or_insert_with(Box::<Cache>::default).min_max = Some(r);
        r
    }

    /// Contribucion de la caja a los anchos intrinsecos de su contenedor, sin margenes.
    pub fn contribution(&mut self, b: u32) -> (f32, f32) {
        let st = self.st(b);
        let l = &st.layout;
        let extra = self.edges(b, 0.0).hor();
        if self.t.b(b).kind == Kind::Replaced {
            // Con solo una proporcion (SVG con `viewBox`) y el ancho automatico no se aporta
            // ancho ninguno: saldra del sitio que dejen los demas (Chrome).
            let n = self.natural_of(b);
            if n.width.is_none() && n.height.is_none() && n.ratio().is_some() && l.width == Size::Auto && self.height_value(b, &l.height, 0.0, None).is_none() {
                let floor = match &l.min_width {
                    Size::Length(rsm_css::LengthPercentage::Px(v)) => self.to_border_box(&st, *v, extra),
                    _ => extra,
                };
                return (floor, floor);
            }
            // Un porcentaje aun no tiene con que resolverse: no acota ni fija el ancho, pero
            // permite encoger la caja hasta cero.
            let (w, _) = self.replaced_fit(b, None, None, f32::MAX);
            let pct = |s: &Size| matches!(s, Size::Length(p) if p.has_percent());
            let squeeze = pct(&l.width) || pct(&l.max_width);
            return (if squeeze { extra } else { w }, w);
        }
        let px = |e: &Self, s: &Size| match s {
            Size::Length(rsm_css::LengthPercentage::Px(v)) => Some(e.to_border_box(&st, *v, extra)),
            _ => None,
        };
        let (mut mn, mut mx) = match &l.width {
            Size::MinContent => {
                let m = self.min_max(b).0;
                (m, m)
            }
            Size::MaxContent => {
                let m = self.min_max(b).1;
                (m, m)
            }
            s => match px(self, s) {
                Some(w) => (w, w),
                None => match (ratio_of(&st), self.definite_height(b, 0.0, None)) {
                    (Some(r), Some(h)) => {
                        let w = self.ratio_width(b, &st, h, r, 0.0);
                        (w, w)
                    }
                    _ if self.t.b(b).kind == Kind::Table => self.table_contribution(b),
                    _ => self.min_max(b),
                },
            },
        };
        if let Some(m) = self.intrinsic_limit(b, &l.max_width, px(self, &l.max_width)) {
            (mn, mx) = (mn.min(m), mx.min(m));
        }
        if let Some(m) = self.intrinsic_limit(b, &l.min_width, px(self, &l.min_width)) {
            (mn, mx) = (mn.max(m), mx.max(m));
        }
        if self.t.b(b).kind == Kind::Table {
            let m = self.min_max(b).0;
            (mn, mx) = (mn.max(m), mx.max(m));
        }
        (mn, mx)
    }

    fn intrinsic_limit(&mut self, b: u32, s: &Size, px: Option<f32>) -> Option<f32> {
        match s {
            Size::MinContent => Some(self.min_max(b).0),
            Size::MaxContent => Some(self.min_max(b).1),
            _ => px,
        }
    }

    /// Contribucion con margenes.
    pub fn outer_contribution(&mut self, b: u32) -> (f32, f32) {
        let m = margins(&self.t.b(b).style, 0.0).used().hor();
        let (mn, mx) = self.contribution(b);
        ((mn + m).max(0.0), (mx + m).max(0.0))
    }

    // --- Elementos reemplazados ---

    /// Tamano de contenido usado de un elemento reemplazado sin limites (`min-*`, `max-*`).
    fn replaced_content(&self, b: u32, cb: Option<f32>, cb_h: Option<f32>) -> (f32, f32) {
        let x = self.t.b(b);
        let n = self.natural_of(b);
        let cb_w = cb.unwrap_or(0.0);
        let e = self.edges(b, cb_w);
        let st = &x.style;
        let inner = |v: Option<f32>, extra: f32| v.map(|v| (v - extra).max(0.0));
        let w = match &st.layout.width {
            Size::Length(l) if cb.is_some() || !l.has_percent() => inner(Some(self.to_border_box(st, l.resolve_non_negative(cb_w), e.hor())), e.hor()),
            _ => None,
        };
        let h = inner(self.height_value(b, &st.layout.height, cb_w, cb_h), e.ver());
        self.complete_replaced(st, n, w, h)
    }

    /// Medidas propias de un elemento reemplazado; con contencion de tamano, las que declara.
    fn natural_of(&self, b: u32) -> NaturalSize {
        let n = self.t.natural.get(&b).copied().unwrap_or_default();
        let st = &self.t.b(b).style;
        let (inline, block) = contained(st);
        if !inline && !block {
            return n;
        }
        let (w, h) = intrinsic_size(st);
        let width = if inline { Some(w) } else { n.width };
        let height = if block { Some(h) } else { n.height };
        NaturalSize { width, height, aspect_ratio: None, no_ratio: true, ..n }
    }

    /// Alto del contenido de una caja con contencion de tamano, que no depende de lo que tiene.
    pub fn contained_height(&self, b: u32) -> Option<f32> {
        let st = &self.t.b(b).style;
        contained(st).1.then(|| intrinsic_size(st).1)
    }

    /// El alto por ancho de una caja, salvo que la contencion de tamano lo ignore.
    fn wrapped(&self, b: u32) -> Option<crate::WrappedHeight> {
        let st = &self.t.b(b).style;
        self.t.wrapped.get(&b).filter(|_| !contained(st).1).cloned()
    }

    pub fn replaced_ratio(&self, b: u32) -> Option<f32> {
        let n = self.natural_of(b);
        let a = &self.t.b(b).style.layout.aspect_ratio;
        match (n.ratio(), a.value()) {
            (Some(r), _) if a.auto => Some(r),
            (n, own) => own.or(n),
        }
    }

    fn complete_replaced(&self, st: &ComputedStyle, n: crate::NaturalSize, w: Option<f32>, h: Option<f32>) -> (f32, f32) {
        let a = &st.layout.aspect_ratio;
        let ratio = match (n.ratio(), a.value()) {
            (Some(r), _) if a.auto => Some(r),
            (n, own) => own.or(n),
        };
        let nat_w = n.width.unwrap_or(match (n.height, ratio) {
            (Some(h), Some(r)) => h * r,
            _ => 300.0,
        });
        let nat_h = |w: f32| match (n.height, ratio) {
            (_, Some(r)) if n.width.is_none() || n.height.is_none() => w / r,
            (Some(h), _) => h,
            _ => 150.0,
        };
        let (w, h) = match (w, h) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, ratio.map_or_else(|| nat_h(w), |r| w / r)),
            (None, Some(h)) => (ratio.map_or(nat_w, |r| h * r), h),
            (None, None) if a.value().is_some() && !(a.auto && n.ratio().is_some()) => (nat_w, ratio.map_or_else(|| nat_h(nat_w), |r| nat_w / r)),
            (None, None) => (nat_w, nat_h(nat_w)),
        };
        (snap(w), snap(h))
    }

    /// Tamano de la caja de borde de un elemento reemplazado. `avail` es el ancho disponible.
    pub fn replaced_size(&mut self, b: u32, cb_w: f32, cb_h: Option<f32>, avail: f32) -> (f32, f32) {
        self.replaced_fit(b, Some(cb_w), cb_h, avail)
    }

    /// Como `replaced_size`; sin ancho de contenedor, los porcentajes horizontales no cuentan.
    fn replaced_fit(&mut self, b: u32, cb: Option<f32>, cb_h: Option<f32>, avail: f32) -> (f32, f32) {
        let st = self.st(b);
        let l = &st.layout;
        let cb_w = cb.unwrap_or(0.0);
        let open = |s: &Size| cb.is_none() && matches!(s, Size::Length(p) if p.has_percent());
        let e = self.edges(b, cb_w);
        let (mut w, mut h) = self.replaced_content(b, cb, cb_h);
        let keyword = !matches!(l.width, Size::Auto | Size::Length(_));
        if keyword && let Some(v) = self.used_length(b, &l.width, cb_w, avail) {
            w = v - e.hor();
        }
        let ratio = self.replaced_ratio(b);
        let auto_w = l.width == Size::Auto || open(&l.width);
        let auto_h = self.height_value(b, &l.height, cb_w, cb_h).is_none();
        if keyword
            && auto_h
            && let Some(r) = ratio
        {
            h = w / r;
        }
        let natural = self.t.natural.get(&b).copied().unwrap_or_default();
        if auto_w && auto_h && natural.width.is_none() && natural.height.is_none() && natural.ratio().is_some() && avail < 1e6 {
            // Solo hay proporcion: ocupa el ancho disponible.
            w = (avail - e.hor()).max(0.0);
            h = ratio.map_or(h, |r| w / r);
        }
        // El texto que se reparte en lineas se estrecha con el sitio que hay.
        let wrapped = self.wrapped(b);
        if wrapped.is_some() && auto_w && avail < 1e6 {
            w = w.min((avail - e.hor()).max(0.0));
        }
        let inner_w = |en: &mut Self, s: &Size| {
            if open(s) {
                return None;
            }
            en.used_length(b, s, cb_w, avail).map(|v| (v - e.hor()).max(0.0))
        };
        let min_w = inner_w(self, &l.min_width).unwrap_or(0.0);
        let max_w = inner_w(self, &l.max_width).unwrap_or(f32::MAX).max(min_w);
        let inner_h = |s: &Size| self.height_value(b, s, cb_w, cb_h).map(|v| (v - e.ver()).max(0.0));
        let min_h = inner_h(&l.min_height).unwrap_or(0.0);
        let max_h = inner_h(&l.max_height).unwrap_or(f32::MAX).max(min_h);
        match ratio {
            Some(r) if auto_w && auto_h && w > 0.0 && h > 0.0 => {
                // Tabla de conflictos de CSS 2.1, 10.4.
                (w, h) = constrain(w, h, r, (min_w, max_w, min_h, max_h));
            }
            Some(r) if auto_w => {
                h = h.clamp(min_h, max_h);
                w = (h * r).clamp(min_w, max_w);
            }
            Some(r) if auto_h => {
                w = w.clamp(min_w, max_w);
                h = (w / r).clamp(min_h, max_h);
            }
            _ => (w, h) = (w.clamp(min_w, max_w), h.clamp(min_h, max_h)),
        }
        if auto_h && let Some(lines) = &wrapped {
            h = lines(w).clamp(min_h, max_h);
        }
        (snap(w) + e.hor(), snap(h) + e.ver())
    }

    fn replaced(&mut self, b: u32, cs: &Constraint) -> Frag {
        let h = match cs.h {
            Some(h) => h,
            None => self.replaced_height(b, cs.w, cs.cb_w, cs.cb_h),
        };
        let mut f = Frag::new(b, cs.w, h);
        f.border = self.border(b);
        f.padding = padding(&self.t.b(b).style, cs.cb_w);
        let natural = self.t.natural.get(&b).copied().unwrap_or_default();
        if let Some(mut n) = natural.baseline {
            if let Some(own) = natural.height.filter(|_| natural.centered) {
                // La mitad que no es entera va arriba, como en Chrome.
                n += ((h - f.border.ver() - f.padding.ver() - own) / 2.0).ceil();
            }
            (f.first, f.last) = (f.border.t + f.padding.t + n, f.border.t + f.padding.t + n);
        }
        f
    }

    /// Alto de borde de un elemento reemplazado cuyo ancho de borde ya se decidio.
    pub fn replaced_height(&mut self, b: u32, w: f32, cb_w: f32, cb_h: Option<f32>) -> f32 {
        let (rw, rh) = self.replaced_size(b, cb_w, cb_h, w);
        let st = self.st(b);
        let auto = self.height_value(b, &st.layout.height, cb_w, cb_h).is_none();
        if auto && let Some(lines) = self.wrapped(b) {
            let e = self.edges(b, cb_w);
            return self.clamp_height(b, lines((w - e.hor()).max(0.0)) + e.ver(), cb_w, cb_h);
        }
        match self.replaced_ratio(b) {
            Some(r) if auto && (rw - w).abs() > 0.02 => {
                let e = self.edges(b, cb_w);
                let h = snap((w - e.hor()).max(0.0) / r) + e.ver();
                self.clamp_height(b, h, cb_w, cb_h)
            }
            _ => rh,
        }
    }

    /// Ancho y alto de una vineta dibujada.
    pub fn symbol_size(&mut self, st: &ComputedStyle) -> (f32, f32) {
        let f = self.font(st);
        (((f.ascent * 2.0 / 3.0 + 1.0) / 2.0).floor() + 2.0, f.ascent)
    }

    pub fn spent(&self) -> bool {
        self.stats.laid_out > self.budget
    }

    // --- Entrada ---

    /// Coloca una caja que establece su propio contexto de formato.
    pub fn layout(&mut self, b: u32, cs: &Constraint) -> u32 {
        if let Some(f) = self.t.b(b).cache.as_ref().and_then(|c| c.get(cs)) {
            self.stats.reused += 1;
            return f;
        }
        if self.spent()
            && let Some(f) = self.t.b(b).cache.as_ref().and_then(|c| c.any(cs.w))
        {
            return f;
        }
        if let Some(f) = self.stretched(b, cs) {
            return self.remember(b, cs, f);
        }
        self.stats.laid_out += 1;
        let f = match self.t.b(b).kind {
            Kind::Flex => self.flex(b, cs),
            Kind::Grid => self.grid(b, cs),
            Kind::Table => self.table(b, cs),
            Kind::Replaced => self.replaced(b, cs),
            Kind::Symbol => {
                let st = self.st(b);
                let (w, h) = self.symbol_size(&st);
                Frag { first: h, last: h, ..Frag::new(b, w, h) }
            }
            _ => self.block(b, cs),
        };
        self.remember(b, cs, f)
    }

    /// Guarda una medida. Su tamano se ajusta a 1/64 px: asi las posiciones que dependen de el
    /// son exactas y no varian segun lo que se reutilice.
    pub fn remember(&mut self, b: u32, cs: &Constraint, mut f: Frag) -> u32 {
        (f.w, f.h) = (snap(f.w), snap(f.h));
        let id = self.f.add(f);
        self.t.bm(b).cache.get_or_insert_with(Box::<Cache>::default).put(*cs, id);
        id
    }

    /// Reutiliza la medida con alto automatico cuando solo cambia el alto de la caja y nada
    /// de lo que contiene depende de el.
    fn stretched(&mut self, b: u32, cs: &Constraint) -> Option<Frag> {
        let h = cs.h?;
        let x = self.t.b(b);
        if x.kind != Kind::Block || x.is(PCT_KIDS | BUTTON | CLAMP | MULTICOL | CELL | FIELDSET) || self.scrolls(b) {
            return None;
        }
        let id = x.cache.as_ref()?.get(&Constraint { h: None, soft: false, ..*cs })?;
        let f = self.f.get(id);
        let positioned = f.kids.iter().any(|k| self.t.b(self.f.get(k.frag).bx).is(OOF));
        if positioned {
            return None;
        }
        self.stats.reused += 1;
        let mut n = Frag::new(b, f.w, h);
        (n.first, n.last, n.border, n.padding) = (f.first, f.last, f.border, f.padding);
        n.kids = f.kids.clone();
        n.lines = f.lines.as_ref().map(|l| Box::new(crate::fragment::Lines { lines: l.lines.clone(), items: l.items.clone() }));
        n.extra = f.extra.as_ref().map(|e| Box::new(Extra { oofs: e.oofs.clone(), floats: e.floats.clone(), ..Extra::default() }));
        self.finish_overflow(&mut n);
        Some(n)
    }

    /// Calcula el area desplazable de un fragmento a partir de sus hijos y lineas.
    pub fn finish_overflow(&self, f: &mut Frag) {
        let mut r = f.padding_box();
        for k in &f.kids {
            r = self.with_child_overflow(r, f, k);
        }
        if let Some(l) = &f.lines {
            for i in &l.items {
                if i.rect.w > 0.0 || i.rect.h > 0.0 {
                    r = r.union(i.rect);
                }
            }
        }
        f.overflow = r;
    }

    /// `r` ampliado con lo que aporta un hijo. Un area sin ancho o sin alto no aporta nada,
    /// como en Chrome (la caja vacia de un texto oculto a un millon de pixeles no crea barra de
    /// desplazamiento); los hijos en flujo de una caja con desplazamiento cuentan aparte, aunque
    /// esten vacios ([`Self::scroll_padding`]).
    pub fn with_child_overflow(&self, r: Rect, parent: &Frag, k: &Link) -> Rect {
        let child = self.visible_overflow(parent, k);
        if child.w > 0.0 && child.h > 0.0 { r.union(child) } else { r }
    }

    /// Area que un hijo aporta al desbordamiento de su padre, en coordenadas de este.
    pub fn visible_overflow(&self, parent: &Frag, k: &Link) -> Rect {
        let f = self.f.get(k.frag);
        let clip = {
            let o = self.overflow(f.bx);
            (o.0 != Overflow::Visible, o.1 != Overflow::Visible)
        };
        let mut r = f.overflow.union(Rect::new(0.0, 0.0, f.w, f.h));
        if clip.0 {
            (r.x, r.w) = (0.0, f.w);
        }
        if clip.1 {
            (r.y, r.h) = (0.0, f.h);
        }
        let st = &self.t.b(f.bx).style;
        if crate::classify::has_transform(st) && self.t.b(f.bx).kind != Kind::Inline {
            let motion = self.t.motion(f, (k.x, k.y), parent);
            r = crate::paint::transform_of(st, crate::paint::reference_box(st, f), motion).bounds(r);
        }
        r.shift(k.x, k.y)
    }
}

/// Tamano que respeta la proporcion `r` y los limites (ancho min y max, alto min y max).
fn constrain(w: f32, h: f32, r: f32, lim: (f32, f32, f32, f32)) -> (f32, f32) {
    let (min_w, max_w, min_h, max_h) = lim;
    let (wide, narrow) = (w > max_w, w < min_w);
    let (tall, short) = (h > max_h, h < min_h);
    match (wide, narrow, tall, short) {
        (true, _, true, _) if max_w / w <= max_h / h => (max_w, (max_w / r).max(min_h)),
        (true, _, true, _) => ((max_h * r).max(min_w), max_h),
        (_, true, _, true) if min_w / w <= min_h / h => ((min_h * r).min(max_w), min_h),
        (_, true, _, true) => (min_w, (min_w / r).min(max_h)),
        (_, true, true, _) => (min_w, max_h),
        (true, _, _, true) => (max_w, min_h),
        (true, ..) => (max_w, (max_w / r).max(min_h)),
        (_, true, ..) => (min_w, (min_w / r).min(max_h)),
        (_, _, true, _) => ((max_h * r).max(min_w), max_h),
        (_, _, _, true) => ((min_h * r).min(max_w), min_h),
        _ => (w, h),
    }
}
