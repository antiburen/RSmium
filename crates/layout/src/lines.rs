//! Formato en linea: reparte el contenido preparado en lineas y coloca cada elemento.

use crate::block::Bfc;
use crate::engine::{Engine, Margins, margins, padding, rtl, style_border};
use crate::fragment::*;
use crate::geom::{Rect, Sides, snap};
use crate::inline::{InlineContent, Item, ItemType, Run, wraps};
use crate::positioned::relative_offset;
use crate::text::{FontStyleInfo, leading};
use crate::tree::{NONE, Part, flag::*};
use rsm_css::ComputedStyle;
use rsm_css::values::*;
use rsm_text::unicode::bidi::reorder_runs;
use std::rc::Rc;

/// Holgura al comparar anchos, menor que 1/64 px.
const EPS: f32 = 0.012;

/// Trozo que no se puede partir: una palabra con los espacios que la siguen, o un elemento.
#[derive(Clone, Copy, Debug)]
struct Seg {
    ty: ItemType,
    item: u32,
    run: u32,
    /// Glifos, incluidos los de los espacios finales.
    glyphs: (u32, u32),
    /// Glifos de espacios finales.
    spaces: u32,
    w: f32,
    /// Ancho de los espacios finales que cuelgan al acabar la linea.
    hang: f32,
    end: u32,
    can_break: bool,
    /// Acaba en un guion opcional.
    hyphen: bool,
    /// Los espacios desaparecen al principio de una linea.
    collapse: bool,
    /// Flotado ya colocado, o espacio inicial descartado.
    done: bool,
}

mod wrap;

/// Donde y con que ancho se colocan las lineas, en coordenadas de la caja de borde.
pub(crate) struct LineArea {
    pub x: f32,
    pub y: f32,
    pub w: f32,
    pub cb_h: Option<f32>,
    /// Esquina de la caja de borde en el contexto de formato.
    pub origin: (f32, f32),
}

#[derive(Default)]
pub(crate) struct LineOut {
    pub lines: Vec<Line>,
    pub items: Vec<LineItem>,
    pub kids: Vec<Link>,
    pub oofs: Vec<Oof>,
    pub first: Option<f32>,
    pub last: Option<f32>,
    pub bottom: f32,
}

/// Final de una linea.
#[derive(Clone, Copy)]
struct Break {
    end: usize,
    /// Ancho sin los espacios finales.
    w: f32,
    forced: bool,
    hyphen: bool,
    /// Principio de la palabra siguiente, partida porque no cabia entera.
    part: Option<Seg>,
}

enum Fit {
    Line(Break),
    /// No cabe nada junto a los flotados: hay que bajar.
    MoveDown,
    /// Un elemento atomico de la linea llega a flotados que su primer pixel no toca: hay que
    /// repetirla con el hueco que deja esa altura (como Chrome). Los flotados ya colocados quedan
    /// marcados y no se colocan otra vez.
    Taller(f32),
}

#[derive(Clone, Copy)]
struct Leaf {
    seg: Seg,
    w: f32,
    level: u8,
}

/// Caja en linea presente en la linea que se construye.
struct OpenBox {
    item: u32,
    bx: u32,
    parent: usize,
    font: Rc<FontStyleInfo>,
    /// Linea base respecto a la de la linea o a la de su grupo alineado.
    shift: f32,
    group: usize,
    rel: (f32, f32),
    edges: Sides,
    margin: Margins,
}

/// Subarbol alineado a un borde de la linea, o la propia linea (el primero).
struct Group {
    bottom: bool,
    top_edge: f32,
    bottom_edge: f32,
    shift: f32,
}

pub(crate) struct Breaker {
    c: Rc<InlineContent>,
    segs: Vec<Seg>,
    fonts: Vec<Option<Rc<FontStyleInfo>>>,
    atoms: Vec<(u32, u32, Sides, f32)>,
}

impl Breaker {
    fn item(&self, s: &Seg) -> &Item {
        &self.c.items[s.item as usize]
    }
    /// Medida ya tomada de una caja atomica. `atoms` se llena en el orden de los segmentos, asi
    /// que esta ordenada por elemento y basta una busqueda binaria (con miles de cajas en una
    /// linea, buscar de una en una hacia cuadratico el corte).
    fn atom(&self, item: u32) -> Option<&(u32, u32, Sides, f32)> {
        let i = self.atoms.partition_point(|a| a.0 < item);
        self.atoms.get(i).filter(|a| a.0 == item)
    }
    fn push_atom(&mut self, a: (u32, u32, Sides, f32)) {
        match self.atoms.last() {
            Some(l) if l.0 >= a.0 => {
                let i = self.atoms.partition_point(|x| x.0 < a.0);
                self.atoms.insert(i, a);
            }
            _ => self.atoms.push(a),
        }
    }
}

impl Engine<'_> {
    fn breaker(&mut self, b: u32) -> Breaker {
        let c = self.inline_content(b);
        let mut segs = Vec::with_capacity(c.text.len() / 6 + c.items.len());
        let mut fonts = Vec::with_capacity(c.items.len());
        for (i, it) in c.items.iter().enumerate() {
            let mut seg = Seg {
                ty: it.ty,
                item: i as u32,
                run: 0,
                glyphs: (0, 0),
                spaces: 0,
                w: 0.0,
                hang: 0.0,
                end: it.end,
                can_break: c.can_break(it.end),
                hyphen: false,
                collapse: false,
                done: false,
            };
            if !matches!(it.ty, ItemType::Text | ItemType::Tab) {
                fonts.push(None);
                segs.push(seg);
                continue;
            }
            let st = self.st(it.bx);
            fonts.push(Some(self.font(&st)));
            let mode = st.text.white_space_collapse;
            seg.collapse = matches!(mode, WhiteSpaceCollapse::Collapse | WhiteSpaceCollapse::PreserveBreaks);
            if it.ty == ItemType::Tab || it.runs.0 == it.runs.1 {
                segs.push(seg);
                continue;
            }
            let hangs = seg.collapse || (wraps(&st) && mode != WhiteSpaceCollapse::BreakSpaces);
            for r in it.runs.0..it.runs.1 {
                split_run(&c, r, hangs, seg, &mut segs);
            }
        }
        Breaker { c, segs, fonts, atoms: Vec::new() }
    }

    /// Margen, borde y relleno de un extremo de una caja en linea. `before` es el izquierdo.
    fn inline_edge(&self, bx: u32, cb_w: f32, left: bool) -> f32 {
        let st = &self.t.b(bx).style;
        let (m, p, b) = (margins(st, cb_w).used(), padding(st, cb_w), style_border(st));
        if left { m.l + p.l + b.l } else { m.r + p.r + b.r }
    }

    fn edge_of(&self, c: &InlineContent, s: &Seg, cb_w: f32) -> f32 {
        let it = &c.items[s.item as usize];
        if !it.edge {
            return 0.0;
        }
        let rtl = rtl(&self.t.b(it.bx).style);
        self.inline_edge(it.bx, cb_w, (it.ty == ItemType::Open) != rtl)
    }

    /// Anchos minimo y maximo de un contexto en linea.
    pub fn inline_min_max(&mut self, b: u32) -> (f32, f32) {
        let mut k = self.breaker(b);
        let st = self.st(b);
        let indent = st.text.text_indent.as_px().unwrap_or(0.0);
        let (mut min, mut max) = (0.0f32, 0.0f32);
        // Linea completa y trozo actual, cada uno con los espacios finales pendientes.
        let (mut line, mut line_hang, mut word, mut word_hang) = (indent, 0.0, indent, 0.0);
        let mut has = false;
        let mut floats = 0.0f32;
        for i in 0..k.segs.len() {
            let s = k.segs[i];
            let it = k.c.items[s.item as usize];
            let mut w = s.w;
            match s.ty {
                ItemType::Newline => {
                    (min, max) = (min.max(word), max.max(line + floats));
                    (line, line_hang, word, word_hang) = (0.0, 0.0, 0.0, 0.0);
                    (has, floats) = (false, 0.0);
                    continue;
                }
                ItemType::Float => {
                    let (mn, mx) = self.outer_contribution(it.bx);
                    min = min.max(mn);
                    floats += mx;
                    continue;
                }
                ItemType::Oof => continue,
                ItemType::Open | ItemType::Close => {
                    // Los espacios anteriores siguen pendientes: pueden acabar la linea.
                    let w = self.edge_of(&k.c, &s, 0.0);
                    (line, word) = (line + w, word + w);
                    continue;
                }
                ItemType::Atomic => {
                    let (mn, mx) = self.outer_contribution(it.bx);
                    line += line_hang + mx;
                    word += word_hang + mn;
                    (line_hang, word_hang, has) = (0.0, 0.0, true);
                    if s.can_break {
                        min = min.max(word);
                        (word, word_hang) = (0.0, 0.0);
                    }
                    continue;
                }
                ItemType::Tab => w = self.tab_width(&k, &s, line + line_hang),
                ItemType::Text => {
                    if !has && s.collapse && s.w == 0.0 {
                        continue;
                    }
                    has = true;
                }
            }
            if s.ty == ItemType::Text && s.w > 0.0 && self.breaks_anywhere(it.bx, true) {
                // Cada grupo de caracteres puede ir en su propia linea.
                let widest = clusters(&k.c, &s).map(|c| c.1).fold(0.0, f32::max);
                min = min.max(word).max(widest);
                (word, word_hang) = (0.0, 0.0);
                line += line_hang + w;
                line_hang = s.hang;
                continue;
            }
            if w != 0.0 || s.hang == 0.0 {
                line += line_hang + w;
                word += word_hang + w;
                (line_hang, word_hang) = (0.0, 0.0);
            }
            line_hang += s.hang;
            word_hang += s.hang;
            if s.can_break && matches!(s.ty, ItemType::Text | ItemType::Tab) {
                let hy = if s.hyphen { self.hyphen_width(&mut k, &s) } else { 0.0 };
                min = min.max(word + hy);
                (word, word_hang) = (0.0, 0.0);
            }
        }
        (min.max(word), max.max(line + floats))
    }

    fn breaks_anywhere(&self, bx: u32, for_min: bool) -> bool {
        let st = &self.t.b(bx).style;
        wraps(st)
            && (st.text.overflow_wrap == OverflowWrap::Anywhere
                || st.text.word_break == WordBreak::BreakWord
                || (!for_min && st.text.overflow_wrap == OverflowWrap::BreakWord))
    }

    fn hyphen_width(&mut self, k: &mut Breaker, s: &Seg) -> f32 {
        k.fonts[s.item as usize].as_ref().map_or(0.0, |f| f.hyphen)
    }

    fn tab_width(&mut self, k: &Breaker, s: &Seg, at: f32) -> f32 {
        let it = k.item(s);
        let st = self.st(it.bx);
        let f = self.font(&st);
        let stop = match st.text.tab_size {
            TabSize::Spaces(n) => n * (f.space + f.style.letter_spacing + f.style.word_spacing).max(0.0),
            TabSize::Length(l) => l,
        };
        if stop <= 0.0 {
            return 0.0;
        }
        let mut next = ((at / stop).floor() + 1.0) * stop;
        // Una tabulacion de menos de medio espacio salta a la siguiente.
        if next - at < f.space * 0.5 {
            next += stop;
        }
        next - at
    }

    /// Coloca todas las lineas de `b`.
    pub fn lines(&mut self, b: u32, area: &LineArea, bfc: &mut Bfc) -> LineOut {
        let mut k = self.breaker(b);
        let st = self.st(b);
        let mut out = LineOut { bottom: area.y, ..LineOut::default() };
        let indent = snap(st.text.text_indent.resolve(area.w));
        let (ox, oy) = area.origin;
        let (l0, r0) = (ox + area.x, ox + area.x + area.w);
        let mut pos = 0;
        let mut text_start = 0u32;
        let mut first = true;
        let mut y = area.y;
        // Anchos maximos de las lineas del parrafo en curso (`text-wrap-style`), de atras adelante.
        let mut caps: Vec<f32> = Vec::new();
        let mut paragraph = true;
        while pos < k.segs.len() {
            let indent = if first { indent } else { 0.0 };
            if paragraph && !matches!(st.text.text_wrap_style, TextWrapStyle::Auto | TextWrapStyle::Stable) {
                caps = self.wrap_caps(&mut k, pos, (area, y, indent, &st), bfc, &mut out);
                caps.reverse();
            }
            let cap = caps.pop().unwrap_or(f32::INFINITY);
            let mut later = Vec::new();
            // Alto de la franja en la que la linea esquiva flotados.
            let mut band_h = 1.0;
            let mut taller = 0;
            let fit = loop {
                let fit = self.fit_line(&mut k, pos, (area, y, indent, band_h, cap), bfc, &mut out, &mut later);
                match fit {
                    Fit::Line(b) => break b,
                    Fit::MoveDown => match bfc.next_edge(oy + y) {
                        Some(n) => y = n - oy,
                        None => break Break::all(&k),
                    },
                    Fit::Taller(h) => {
                        // Cada caja mas alta repite la linea. Tras unas pocas, la franja toma el
                        // alto de la mayor que queda: sin esto, muchas cajas cada vez mas altas
                        // junto a muchos flotados hacian el coste cubico.
                        taller += 1;
                        band_h = h;
                        if taller > 3 {
                            band_h = h.max(self.tallest_ahead(&mut k, pos, area));
                        }
                    }
                }
            };
            let (l, r) = bfc.band(oy + y, band_h, l0, r0);
            let mut span = (l - ox, (r - l).max(0.0));
            if rtl(&st) {
                span.1 -= indent;
            } else {
                span = (span.0 + indent, span.1 - indent);
            }
            let last = fit.end >= k.segs.len() && fit.part.is_none();
            let clamp = bfc.clamp == Some(1) && !last;
            let text_end = match &fit.part {
                Some(p) => p.end,
                None => k.segs[..fit.end].last().map_or(0, |s| s.end),
            };
            let place = Place { y, x: span.0, avail: span.1, area, last: last || fit.forced, clamp, text: text_start..text_end };
            let h = self.build_line(b, &mut k, pos, &fit, place, &mut out);
            text_start = text_end;
            if h > 0.0 {
                first = false;
            }
            y += h;
            if h > 0.0 {
                bfc.count_line(oy + y);
            }
            for f in later {
                self.line_float(f, (area, y), bfc, &mut out);
            }
            pos = fit.end;
            paragraph = fit.forced;
        }
        out.bottom = y;
        out
    }

    fn line_float(&mut self, bx: u32, at: (&LineArea, f32), bfc: &mut Bfc, out: &mut LineOut) {
        let (a, y) = at;
        let (ox, oy) = a.origin;
        let cs = (a.w, a.cb_h);
        let link = self.place_float(bx, bfc, (ox + a.x, ox + a.x + a.w, oy + y), cs);
        let link = Link { x: link.x - ox, y: link.y - oy, ..link };
        out.oofs.extend(self.lifted_oofs(&link));
        out.kids.push(link);
    }

    /// Mide un elemento atomico y devuelve su ancho con margenes.
    fn atomic_width(&mut self, k: &mut Breaker, s: &Seg, a: &LineArea) -> f32 {
        if let Some(x) = k.atom(s.item) {
            return x.3;
        }
        let bx = k.item(s).bx;
        let st = self.st(bx);
        let m = margins(&st, a.w).used();
        let avail = (a.w - m.hor()).max(0.0);
        let w = if self.t.b(bx).kind == crate::tree::Kind::Replaced {
            self.replaced_size(bx, a.w, a.cb_h, avail).0
        } else {
            self.used_width(bx, avail, true, (a.w, a.cb_h))
        };
        let h = self.definite_height(bx, a.w, a.cb_h);
        let h = h.filter(|_| self.t.b(bx).kind != crate::tree::Kind::Replaced);
        let f = self.layout(bx, &Constraint::new(w, a.w, a.cb_h).height(h));
        let mut w = self.f.get(f).w + m.hor();
        if self.t.b(bx).kind == crate::tree::Kind::Symbol {
            // Vineta interior: Chrome la separa 1em del texto.
            w += st.font.font_size.0 - 1.0;
        }
        k.push_atom((s.item, f, m, w));
        w
    }

    /// Alto de la caja atomica mas alta que puede caber en la linea que empieza en `pos`: las que
    /// quedan hasta llenar el ancho del area.
    fn tallest_ahead(&mut self, k: &mut Breaker, pos: usize, area: &LineArea) -> f32 {
        let (mut w, mut tallest) = (0.0, 0.0f32);
        for i in pos..k.segs.len() {
            self.stats.line_steps += 1;
            let s = k.segs[i];
            match s.ty {
                ItemType::Atomic => {
                    w += self.atomic_width(k, &s, area);
                    if let Some(&(_, f, m, _)) = k.atom(s.item) {
                        tallest = tallest.max(self.f.get(f).h + m.ver());
                    }
                }
                ItemType::Text => w += s.w,
                // Un salto forzado acaba la linea: mirar mas alla hacia cubicas las lineas de `<br>`.
                ItemType::Newline => break,
                _ => {}
            }
            if w > area.w + EPS {
                break;
            }
        }
        tallest
    }

    /// Decide hasta donde llega la linea que empieza en `pos`.
    fn fit_line(&mut self, k: &mut Breaker, pos: usize, at: (&LineArea, f32, f32, f32, f32), bfc: &mut Bfc, out: &mut LineOut, later: &mut Vec<u32>) -> Fit {
        // `cap` es el ancho maximo que pide `text-wrap-style`.
        let (area, y, indent, band_h, cap) = at;
        let (ox, oy) = area.origin;
        let (l0, r0) = (ox + area.x, ox + area.x + area.w);
        let band = |bfc: &Bfc| {
            let (l, r) = bfc.band(oy + y, band_h, l0, r0);
            (r - l, r - l < area.w - EPS)
        };
        let (mut avail, mut narrowed) = band(bfc);
        avail = avail.min(cap) - indent;
        // `w` incluye los espacios pendientes; `hang` es cuanto de ello cuelga.
        let (mut w, mut hang) = (0.0f32, 0.0f32);
        // Ultimo punto de corte que cabe, y el anterior.
        let mut ok: Option<Break> = None;
        let mut prior: Option<Break> = None;
        let mut has = false;
        let mut i = pos;
        k.atoms.clear();
        while i < k.segs.len() {
            self.stats.line_steps += 1;
            let s = k.segs[i];
            let mut width = s.w;
            match s.ty {
                ItemType::Newline => {
                    return Fit::Line(Break { end: i + 1, w: w - hang, forced: true, hyphen: false, part: None });
                }
                ItemType::Float => {
                    if !s.done {
                        let bx = k.item(&s).bx;
                        k.segs[i].done = true;
                        let fw = self.float_width(bx, (area.w, area.cb_h));
                        if later.is_empty() && (w - hang + fw <= avail + EPS || !has) {
                            self.line_float(bx, (area, y), bfc, out);
                            (avail, narrowed) = band(bfc);
                            avail = avail.min(cap) - indent;
                        } else {
                            later.push(bx);
                        }
                    }
                    i += 1;
                    continue;
                }
                ItemType::Oof => {
                    i += 1;
                    continue;
                }
                ItemType::Open => {
                    w += self.edge_of(&k.c, &s, area.w);
                    i += 1;
                    continue;
                }
                ItemType::Close => {
                    let edge = self.edge_of(&k.c, &s, area.w);
                    w += edge;
                    if edge > 0.0 && w - hang > avail + EPS {
                        // El borde final va con la palabra que cierra.
                        let last = if ok.is_some_and(|b| b.end == i) { prior } else { ok };
                        if let Some(b) = last {
                            return Fit::Line(b);
                        }
                    }
                    // Un cierre tras el punto de corte se queda en esta linea.
                    if let Some(b) = &mut ok
                        && b.end == i
                    {
                        (b.end, b.w) = (i + 1, w - hang);
                    }
                    i += 1;
                    continue;
                }
                ItemType::Atomic => {
                    width = self.atomic_width(k, &s, area);
                    if let Some(&(_, f, m, _)) = k.atom(s.item) {
                        let h = self.f.get(f).h + m.ver();
                        if h > band_h + EPS {
                            let (l, r) = bfc.band(oy + y, h, l0, r0);
                            if r - l < avail + indent - EPS {
                                return Fit::Taller(h);
                            }
                        }
                    }
                }
                ItemType::Tab => {
                    width = self.tab_width(k, &s, w);
                    k.segs[i].w = width;
                }
                ItemType::Text => {
                    if !has && s.collapse && s.w == 0.0 && s.hang > 0.0 {
                        (k.segs[i].hang, k.segs[i].done) = (0.0, true);
                        i += 1;
                        continue;
                    }
                }
            }
            let bx = k.item(&s).bx;
            let hy = if s.hyphen && s.can_break { self.hyphen_width(k, &s) } else { 0.0 };
            if width > 0.0 && w + width > avail + EPS {
                if let Some(b) = ok {
                    return Fit::Line(b);
                }
                if narrowed && self.can_move(k, pos, i) {
                    return Fit::MoveDown;
                }
                if s.ty == ItemType::Text && self.breaks_anywhere(bx, false) {
                    let (head, tail) = split_seg(&k.c, &s, avail - w, !has);
                    if let (Some(head), Some(tail)) = (head, tail) {
                        k.segs[i] = tail;
                        w += head.w;
                        return Fit::Line(Break { end: i, w, forced: false, hyphen: false, part: Some(head) });
                    }
                }
            }
            has = true;
            if width > 0.0 || s.hang == 0.0 {
                hang = 0.0;
            }
            w += width + s.hang;
            hang += s.hang;
            let fits = hy == 0.0 || w - hang + hy <= avail + EPS || ok.is_none();
            if s.can_break && fits {
                prior = ok;
                ok = Some(Break { end: i + 1, w: w - hang + hy, forced: false, hyphen: hy > 0.0, part: None });
            }
            i += 1;
        }
        Fit::Line(Break { end: i, w: w - hang, forced: false, hyphen: false, part: None })
    }

    /// Bajar la linea por debajo de los flotados solo sirve si algo de ella permite saltos.
    fn can_move(&self, k: &Breaker, pos: usize, i: usize) -> bool {
        k.segs[pos..=i].iter().any(|s| !s.done)
    }

    /// Coloca los elementos de una linea y devuelve su alto.
    fn build_line(&mut self, b: u32, k: &mut Breaker, pos: usize, fit: &Break, p: Place, out: &mut LineOut) -> f32 {
        let root = self.st(b);
        let mut leaves: Vec<Leaf> = Vec::new();
        for s in k.segs[pos..fit.end].iter().chain(&fit.part) {
            if s.done {
                continue;
            }
            let it = k.item(s);
            if let Some(l) = leaves.last_mut()
                && l.seg.ty == ItemType::Text
                && s.ty == ItemType::Text
                && l.seg.run == s.run
                && l.seg.item == s.item
            {
                let g = &mut l.seg.glyphs;
                (g.0, g.1) = (g.0.min(s.glyphs.0), g.1.max(s.glyphs.1));
                l.w += l.seg.hang + s.w;
                (l.seg.hang, l.seg.spaces, l.seg.end) = (s.hang, s.spaces, s.end);
                continue;
            }
            let level = if s.ty == ItemType::Text && it.runs.0 != it.runs.1 { k.c.runs[s.run as usize].level } else { it.level };
            let w = match s.ty {
                ItemType::Open | ItemType::Close => self.edge_of(&k.c, s, p.area.w),
                ItemType::Atomic => k.atom(s.item).map_or(0.0, |a| a.3),
                _ => s.w,
            };
            leaves.push(Leaf { seg: *s, w, level });
        }
        // Los espacios finales cuelgan: no ocupan.
        let mut trailing = true;
        for l in leaves.iter_mut().rev() {
            if l.seg.ty == ItemType::Text {
                if trailing && !l.seg.collapse {
                    // Los espacios conservados cuelgan, pero forman parte del texto.
                    l.w += l.seg.hang;
                    trailing = false;
                } else if trailing {
                    let r = &k.c.runs.get(l.seg.run as usize);
                    let n = l.seg.spaces;
                    if r.is_some_and(Run::rtl) {
                        l.seg.glyphs.0 += n;
                    } else {
                        l.seg.glyphs.1 -= n;
                    }
                    trailing = l.w == 0.0;
                } else {
                    l.w += l.seg.hang;
                }
            } else if matches!(l.seg.ty, ItemType::Atomic | ItemType::Tab) {
                trailing = false;
            }
        }
        leaves.retain(|l| l.seg.ty != ItemType::Text || l.seg.glyphs.0 < l.seg.glyphs.1 || l.seg.run == 0 && l.w > 0.0);

        let text_align = self.text_align(b);
        let mut align = if p.last {
            match root.text.text_align_last {
                TextAlignLast::Auto if text_align == TextAlign::Justify => TextAlign::Start,
                TextAlignLast::Auto => text_align,
                TextAlignLast::Start => TextAlign::Start,
                TextAlignLast::End => TextAlign::End,
                TextAlignLast::Left => TextAlign::Left,
                TextAlignLast::Right => TextAlign::Right,
                TextAlignLast::Center => TextAlign::Center,
                TextAlignLast::Justify => TextAlign::Justify,
            }
        } else {
            text_align
        };
        let free = p.avail - fit.w;
        let mut justify = 0.0;
        if align == TextAlign::Justify {
            let count = |l: &Leaf| spaces_in(&k.c, &l.seg) as f32;
            let total: f32 = leaves.iter().map(count).sum();
            if free > 0.0 && total > 0.0 && root.text.text_justify != TextJustify::None {
                justify = free / total;
                for l in &mut leaves {
                    l.w += justify * spaces_in(&k.c, &l.seg) as f32;
                }
            } else {
                align = TextAlign::Start;
            }
        }
        let base_rtl = rtl(&root);
        let off = match align {
            TextAlign::Center | TextAlign::WebkitCenter if free > 0.0 || !base_rtl => (free / 2.0).max(0.0),
            TextAlign::Right | TextAlign::WebkitRight => free.max(0.0),
            TextAlign::Start | TextAlign::MatchParent if base_rtl => free,
            TextAlign::End if !base_rtl => free.max(0.0),
            TextAlign::Left | TextAlign::WebkitLeft | TextAlign::End if base_rtl => free.min(0.0),
            TextAlign::Center | TextAlign::WebkitCenter => free,
            _ => 0.0,
        };
        let x0 = p.x + snap(off);

        if k.c.bidi {
            let mut v: Vec<(usize, u8)> = leaves.iter().enumerate().map(|(i, l)| (i, l.level)).collect();
            reorder_runs(&mut v);
            leaves = v.into_iter().map(|(i, _)| leaves[i]).collect();
        }

        // Alto: cada caja en linea aporta su interlineado.
        let mut v = Vertical { boxes: Vec::new(), groups: Vec::new() };
        let root_font = self.font(&root);
        let (ra, rd) = root_font.strut();
        // Vacio hasta que algo crezca: con `line-height` menor que la fuente, el puntal entero
        // queda por encima de la linea base y la linea mide 0 (Chrome), no lo que baja hasta ella.
        v.groups.push(Group { bottom: false, top_edge: f32::INFINITY, bottom_edge: f32::NEG_INFINITY, shift: 0.0 });
        let strict = !self.line_quirks || self.t.b(b).part == Part::Marker;
        if strict {
            v.grow(0, -ra, rd);
        }
        let mut content = fit.forced;
        if fit.forced && !strict {
            v.grow(0, -ra, rd);
        }
        let mut atoms: std::collections::HashMap<u32, (u32, f32, usize, usize)> = std::collections::HashMap::new();
        for l in &leaves {
            let it = *k.item(&l.seg);
            let up = self.open_box(&mut v, &k.c, owner(&l.seg, &it), p.area.w, &root_font);
            match l.seg.ty {
                ItemType::Text | ItemType::Tab => {
                    content = true;
                    let (shift, group, font) = match up {
                        Some(u) => (v.boxes[u].shift, v.boxes[u].group, v.boxes[u].font.clone()),
                        None => (0.0, 0, root_font.clone()),
                    };
                    if !strict {
                        let (a, d) = font.strut();
                        v.grow(group, shift - a, shift + d);
                    }
                    // Las marcas de enfasis piden sitio encima o debajo de las letras (medido en
                    // Chrome 159: medio `em` debajo y cuatro decimas encima).
                    let own = &self.t.b(it.bx).style;
                    if own.rare.text_emphasis_style.mark().is_some() {
                        let size = own.font.font_size.0;
                        if own.rare.text_emphasis_position.under {
                            v.grow(group, shift, shift + font.descent + (size * 0.5).round());
                        } else {
                            v.grow(group, shift - font.ascent - (size * 0.4).round(), shift);
                        }
                    }
                    let run = k.c.runs.get(l.seg.run as usize).filter(|_| l.seg.ty == ItemType::Text);
                    let up_part = self.t.b(self.t.b(it.bx).parent).part;
                    if font.normal_line_height()
                        && up_part != Part::Marker
                        && let Some(r) = run
                    {
                        let f = &self.text.fonts[r.font as usize];
                        let (a, d) = leading(f.ascent, f.descent, f.ascent + f.descent + f.line_gap);
                        v.grow(group, shift - a, shift + d);
                    }
                }
                ItemType::Open | ItemType::Close => content |= l.w != 0.0,
                // Un salto de linea cuenta como texto para la caja que lo contiene.
                ItemType::Newline if !strict => {
                    if let Some(u) = up {
                        let (a, d) = v.boxes[u].font.strut();
                        v.grow(v.boxes[u].group, v.boxes[u].shift - a, v.boxes[u].shift + d);
                    }
                }
                ItemType::Atomic => {
                    content = true;
                    let Some(&(_, frag, m, _)) = k.atom(l.seg.item) else {
                        continue;
                    };
                    let base = self.atomic_baseline(it.bx, frag, &m);
                    let h = self.f.get(frag).h + m.ver();
                    let st = self.st(it.bx);
                    let parent = match up {
                        Some(u) => (v.boxes[u].shift, v.boxes[u].group, v.boxes[u].font.clone()),
                        None => (0.0, 0, root_font.clone()),
                    };
                    let (shift, group) = v.align(&st, (base, h - base), &parent);
                    v.grow(group, shift - base, shift + h - base);
                    atoms.entry(l.seg.item).or_insert((l.seg.item, shift - base, group, usize::MAX));
                }
                _ => {}
            }
        }
        let (h, base) = if content { v.finish() } else { (0.0, f32::NAN) };

        // Posiciones horizontales, abriendo y cerrando cajas en orden visual.
        let first_item = out.items.len();
        let mut stack: Vec<(usize, usize, f32, bool)> = Vec::new();
        let mut x = x0;
        let top = p.y;
        let line_w: f32 = leaves.iter().map(|l| l.w).sum();
        let cut = self.ellipsis(b, &p, (x0, line_w), base_rtl);
        // Ya se ha colocado algo en la linea.
        let mut seen = false;
        for l in &leaves {
            let it = *k.item(&l.seg);
            let up = v.find(owner(&l.seg, &it));
            let odd = l.level % 2 == 1;
            let left_edge = (it.ty == ItemType::Open) != odd;
            let edge = matches!(it.ty, ItemType::Open | ItemType::Close);
            let start = match (edge && left_edge && it.edge, up) {
                (true, Some(u)) => {
                    let m = v.boxes[u].margin.used();
                    x + m.l
                }
                _ => x,
            };
            // Cierra lo que no contiene a esta hoja y abre lo que falta.
            let mut chain: Vec<usize> = Vec::new();
            let mut c = up.unwrap_or(usize::MAX);
            while c != usize::MAX {
                chain.push(c);
                c = v.boxes[c].parent;
            }
            chain.reverse();
            let keep = stack.iter().zip(&chain).take_while(|(s, c)| s.0 == **c).count();
            while stack.len() > keep {
                self.close_box(&v, &mut stack, x, false, out, (top, base));
            }
            for &c in &chain[keep..] {
                let real = edge && left_edge && it.edge && Some(c) == up;
                stack.push((c, out.items.len(), start, real));
                out.items.push(LineItem { kind: ItemKind::Box { items: 0, open: real, close: false }, bx: v.boxes[c].bx, rect: Rect::default(), ascent: 0.0 });
            }
            let rel = up.map_or((0.0, 0.0), |u| v.boxes[u].rel);
            let shift = |group: usize, s: f32| top + base + v.groups[group].shift + s;
            match l.seg.ty {
                ItemType::Open | ItemType::Close if !left_edge && it.edge => {
                    if let Some(u) = up {
                        let m = v.boxes[u].margin.used();
                        self.close_box(&v, &mut stack, x + l.w - m.r, true, out, (top, base));
                    }
                }
                ItemType::Text if l.w > 0.0 || l.seg.glyphs.0 < l.seg.glyphs.1 => {
                    let (s, g, font) = match up {
                        Some(u) => (v.boxes[u].shift, v.boxes[u].group, &v.boxes[u].font),
                        None => (0.0, 0, &root_font),
                    };
                    let w = l.w.max(0.0);
                    let r = Rect::new(x, shift(g, s) - font.ascent, w, font.ascent + font.descent);
                    let item = LineItem {
                        kind: ItemKind::Text { run: l.seg.run, start: l.seg.glyphs.0, end: l.seg.glyphs.1 },
                        bx: it.bx,
                        rect: r.shift(rel.0, rel.1),
                        ascent: font.ascent,
                    };
                    out.items.push(cut_text(&k.c, item, x, justify, cut));
                }
                ItemType::Atomic => {
                    let a = k.atom(l.seg.item).copied();
                    let pos = atoms.get(&l.seg.item).copied();
                    if let (Some((_, frag, m, _)), Some((_, s, g, _))) = (a, pos) {
                        let st = self.st(it.bx);
                        let own = relative_offset(&st, p.area.w, p.area.cb_h);
                        let lead = if self.t.b(it.bx).kind == crate::tree::Kind::Symbol { -1.0 } else { 0.0 };
                        let link = Link { frag, x: x + m.l + lead + rel.0 + own.0, y: shift(g, s) + m.t + rel.1 + own.1 };
                        let f = self.f.get(frag);
                        let r = Rect::new(link.x, link.y, f.w, f.h);
                        if cut.is_none_or(|c| x >= c.0 - EPS && x + l.w <= c.1 + EPS) {
                            let kid = out.kids.len() as u32;
                            out.items.push(LineItem { kind: ItemKind::Atomic { kid }, bx: it.bx, rect: r, ascent: 0.0 });
                        }
                        out.oofs.extend(self.lifted_oofs(&link));
                        out.kids.push(link);
                    }
                }
                ItemType::Oof => {
                    let block = self.was_block(it.bx);
                    let (ox, oy, ax) = if !block {
                        (x, top, if base_rtl { Edge::End } else { Edge::Start })
                    } else {
                        let y = if seen { top + h } else { top };
                        let left = p.area.x;
                        if base_rtl { (left + p.area.w, y, Edge::End) } else { (left, y, Edge::Start) }
                    };
                    out.oofs.push(Oof { bx: it.bx, x: ox, y: oy, ax, ay: Edge::Start });
                }
                _ => {}
            }
            seen |= l.w != 0.0 || l.seg.ty == ItemType::Atomic;
            x += l.w;
        }
        while !stack.is_empty() {
            self.close_box(&v, &mut stack, x, false, out, (top, base));
        }
        let extra = |x: f32, w: f32, hyphen: bool| LineItem {
            kind: ItemKind::Extra { hyphen },
            bx: b,
            ascent: root_font.ascent,
            rect: Rect::new(x, top + base - root_font.ascent, w, root_font.ascent + root_font.descent),
        };
        if fit.hyphen {
            let w = root_font.hyphen;
            out.items.push(extra(if base_rtl { x0 - w } else { x }, w, true));
        }
        if let Some((l, r, _)) = cut {
            let w = root_font.ellipsis;
            out.items.push(extra(if base_rtl { l - w } else { r }, w, false));
        }
        if content {
            out.first.get_or_insert(top + base);
            out.last = Some(top + base);
        }
        if content || out.items.len() > first_item {
            out.lines.push(Line {
                rect: Rect::new(x0, top, line_w, h),
                baseline: if content { base } else { 0.0 },
                items: first_item as u32..out.items.len() as u32,
                text: p.text,
                justify,
                forced: fit.forced,
            });
        }
        h
    }

    fn close_box(&self, v: &Vertical, stack: &mut Vec<(usize, usize, f32, bool)>, x: f32, real: bool, out: &mut LineOut, at: (f32, f32)) {
        let Some((c, item, start, _)) = stack.pop() else {
            return;
        };
        let o = &v.boxes[c];
        let y = at.0 + at.1 + v.groups[o.group].shift + o.shift - o.font.ascent - o.edges.t;
        let n = (out.items.len() - item - 1) as u32;
        let i = &mut out.items[item];
        if let ItemKind::Box { items, close, .. } = &mut i.kind {
            (*items, *close) = (n, real);
        }
        let w = (x - start).max(0.0);
        i.rect = if y.is_nan() {
            // Linea sin contenido: no tiene alto.
            Rect::new(start + o.rel.0, at.0 + o.rel.1, w, 0.0)
        } else {
            let h = o.font.ascent + o.font.descent + o.edges.ver();
            Rect::new(start + o.rel.0, y + o.rel.1, w, h)
        };
    }

    /// Asegura que la caja en linea abierta por `item` y sus ancestros estan en la lista.
    fn open_box(&mut self, v: &mut Vertical, c: &InlineContent, item: u32, cb_w: f32, root: &Rc<FontStyleInfo>) -> Option<usize> {
        if item == NONE {
            return None;
        }
        if let Some(i) = v.find(item) {
            return Some(i);
        }
        let mut chain = vec![item];
        let mut up = usize::MAX;
        let mut i = c.items[item as usize].parent;
        while i != NONE {
            if let Some(f) = v.find(i) {
                up = f;
                break;
            }
            chain.push(i);
            i = c.items[i as usize].parent;
        }
        for &i in chain.iter().rev() {
            let bx = c.items[i as usize].bx;
            let st = self.st(bx);
            let font = self.font(&st);
            let parent = match v.boxes.get(up) {
                Some(p) => (p.shift, p.group, p.font.clone()),
                None => (0.0, 0, root.clone()),
            };
            let (a, d) = font.strut();
            let (shift, group) = v.align(&st, (a, d), &parent);
            let edges = padding(&st, cb_w) + style_border(&st);
            // En los modos quirks, una caja en linea sin borde ni relleno a los lados no da alto
            // por si misma: solo su texto.
            if !self.line_quirks || edges.l != 0.0 || edges.r != 0.0 {
                v.grow(group, shift - a, shift + d);
            }
            let rel = v.boxes.get(up).map_or((0.0, 0.0), |p| p.rel);
            let own = relative_offset(&st, cb_w, None);
            v.boxes.push(OpenBox {
                item: i,
                bx,
                parent: up,
                font,
                shift,
                group,
                rel: (rel.0 + own.0, rel.1 + own.1),
                edges,
                margin: margins(&st, cb_w),
            });
            up = v.boxes.len() - 1;
        }
        Some(up)
    }

    /// Distancia del borde de margen superior a la linea base de una caja atomica.
    fn atomic_baseline(&self, bx: u32, frag: u32, m: &Sides) -> f32 {
        let f = self.f.get(frag);
        let x = self.t.b(bx);
        let block = x.kind == crate::tree::Kind::Block;
        let base = if block { f.last } else { f.first };
        let clipped = block && self.scrolls(bx) && !x.is(BUTTON);
        if base.is_nan() || clipped { f.h + m.ver() } else { m.t + base }
    }

    /// Tramo horizontal visible cuando hay que poner puntos suspensivos: (izq., der., forzado).
    fn ellipsis(&mut self, b: u32, p: &Place, line: (f32, f32), base_rtl: bool) -> Option<(f32, f32, bool)> {
        let x = self.t.b(b);
        let holder = if x.part == Part::Anonymous && x.host != NONE { x.host } else { b };
        let st = self.st(holder);
        let over = line.1 > p.avail + 0.02;
        let wants = over && st.misc.text_overflow != TextOverflow::Clip && self.overflow(holder).0 != Overflow::Visible;
        if !wants && !p.clamp {
            return None;
        }
        let own = self.st(b);
        let w = self.font(&own).ellipsis;
        if base_rtl {
            let r = p.x + p.avail;
            Some(((r - p.avail + w).max(line.0), r, p.clamp))
        } else {
            Some((line.0, (p.x + p.avail - w).min(line.0 + line.1).max(line.0), p.clamp))
        }
    }

    /// Antes de sacarla del flujo, la caja era de bloque: su posicion estatica empieza en
    /// la linea siguiente.
    fn was_block(&self, bx: u32) -> bool {
        let x = self.t.b(bx);
        x.part == Part::Element && !x.style.original_display.is_inline_level()
    }
}

/// `Open` de la caja en linea a la que pertenece un trozo; el de un `Open` es el mismo.
fn owner(s: &Seg, it: &Item) -> u32 {
    if it.ty == ItemType::Open { s.item } else { it.parent }
}

struct Place<'a> {
    y: f32,
    x: f32,
    avail: f32,
    area: &'a LineArea,
    /// Ultima linea del parrafo.
    last: bool,
    /// Ultima linea admitida por `line-clamp`.
    clamp: bool,
    text: std::ops::Range<u32>,
}

impl Break {
    fn all(k: &Breaker) -> Self {
        let w = k.segs.iter().map(|s| s.w + s.hang).sum();
        Self { end: k.segs.len(), w, forced: false, hyphen: false, part: None }
    }
}

struct Vertical {
    boxes: Vec<OpenBox>,
    groups: Vec<Group>,
}

impl Vertical {
    fn find(&self, item: u32) -> Option<usize> {
        self.boxes.iter().rposition(|b| b.item == item)
    }

    fn grow(&mut self, g: usize, top: f32, bottom: f32) {
        let g = &mut self.groups[g];
        (g.top_edge, g.bottom_edge) = (g.top_edge.min(top), g.bottom_edge.max(bottom));
    }

    /// Linea base de una caja con ese ascenso y descenso segun su `vertical-align`, y grupo al
    /// que pertenece. `parent` es (linea base, grupo, fuente) del padre.
    fn align(&mut self, st: &ComputedStyle, size: (f32, f32), parent: &(f32, usize, Rc<FontStyleInfo>)) -> (f32, usize) {
        let (a, d) = size;
        let (up, group, pf) = parent;
        let delta = match &st.layout.vertical_align {
            VerticalAlign::Baseline => 0.0,
            VerticalAlign::Sub => snap(pf.size / 5.0 + 1.0),
            VerticalAlign::Super => -snap(pf.size / 3.0 + 1.0),
            VerticalAlign::Middle => snap((a - d) / 2.0 - pf.x_height / 2.0),
            VerticalAlign::TextTop => a - pf.ascent,
            VerticalAlign::TextBottom => pf.descent - d,
            VerticalAlign::Length(l) => {
                let lh = st.font.line_height.resolve(st.font.font_size.0, || pf.line_height());
                -snap(l.resolve(lh))
            }
            v @ (VerticalAlign::Top | VerticalAlign::Bottom) => {
                let bottom = *v == VerticalAlign::Bottom;
                self.groups.push(Group { bottom, top_edge: -a, bottom_edge: d, shift: 0.0 });
                return (0.0, self.groups.len() - 1);
            }
        };
        (up + delta, *group)
    }

    /// Alto de la linea y posicion de su linea base.
    fn finish(&mut self) -> (f32, f32) {
        let (mut top, mut bottom) = (self.groups[0].top_edge, self.groups[0].bottom_edge);
        if top > bottom {
            (top, bottom) = (0.0, 0.0);
        }
        for g in &self.groups[1..] {
            let h = g.bottom_edge - g.top_edge;
            if h > bottom - top {
                if g.bottom { top = bottom - h } else { bottom = top + h }
            }
        }
        for g in &mut self.groups[1..] {
            g.shift = if g.bottom { bottom - g.bottom_edge } else { top - g.top_edge };
        }
        ((bottom - top).max(0.0), -top)
    }
}

/// Corta un tramo formado en palabras, segun los saltos permitidos.
fn split_run(c: &InlineContent, run: u32, hangs: bool, proto: Seg, out: &mut Vec<Seg>) {
    let r = &c.runs[run as usize];
    let (g0, g1) = r.glyphs;
    let n = g1 - g0;
    // Un tramo sin glifos (solo controles de direccion) no tiene palabras.
    if n == 0 {
        return;
    }
    let rtl = r.rtl();
    let at = |i: u32| if rtl { g1 - 1 - i } else { g0 + i };
    let bytes = c.text.as_bytes();
    let fresh = |from: u32| Seg { run, glyphs: (from, from), w: 0.0, hang: 0.0, ..proto };
    let mut seg = fresh(at(0));
    let mut begun = 0;
    let mut i = 0;
    while i < n {
        let cl = c.glyphs[at(i) as usize].cluster;
        let mut adv = 0.0;
        let first = i;
        while i < n && c.glyphs[at(i) as usize].cluster == cl {
            adv += c.glyphs[at(i) as usize].advance;
            i += 1;
        }
        let pos = r.start + u32::from(cl);
        let end = if i < n { r.start + u32::from(c.glyphs[at(i) as usize].cluster) } else { r.end };
        if hangs && bytes.get(pos as usize) == Some(&b' ') {
            seg.hang += adv;
            seg.spaces += i - first;
        } else {
            seg.w += seg.hang + adv;
            (seg.hang, seg.spaces) = (0.0, 0);
        }
        if i == n || c.can_break(end) {
            seg.glyphs = if rtl { (at(i - 1), at(begun) + 1) } else { (at(begun), at(i - 1) + 1) };
            seg.end = end;
            seg.can_break = c.can_break(end);
            seg.hyphen = end >= 2 && bytes.get(end as usize - 2..end as usize) == Some(&[0xC2, 0xAD]);
            out.push(seg);
            if i < n {
                seg = fresh(at(i));
                seg.spaces = 0;
                begun = i;
            }
        }
    }
}

/// Grupos de caracteres de un trozo en orden logico: (fin en glifos logicos, ancho, texto).
fn clusters<'a>(c: &'a InlineContent, s: &Seg) -> impl Iterator<Item = (u32, f32, u32)> + 'a {
    let r = c.runs[s.run as usize];
    let (g0, g1) = s.glyphs;
    let n = g1 - g0;
    let rtl = r.rtl();
    let end = s.end;
    let mut i = 0;
    std::iter::from_fn(move || {
        let at = |i: u32| if rtl { g1 - 1 - i } else { g0 + i };
        if i >= n {
            return None;
        }
        let cl = c.glyphs[at(i) as usize].cluster;
        let mut w = 0.0;
        while i < n && c.glyphs[at(i) as usize].cluster == cl {
            w += c.glyphs[at(i) as usize].advance;
            i += 1;
        }
        let e = if i < n { r.start + u32::from(c.glyphs[at(i) as usize].cluster) } else { end };
        Some((i, w, e))
    })
}

/// Parte un trozo para que su principio quepa en `room`. Con `force` toma al menos un grupo.
fn split_seg(c: &InlineContent, s: &Seg, room: f32, force: bool) -> (Option<Seg>, Option<Seg>) {
    let (mut n, mut w, mut end) = (0, 0.0, s.end);
    for (i, cw, e) in clusters(c, s) {
        if w + cw > room + EPS && !(force && n == 0) {
            break;
        }
        w += cw;
        (n, end) = (i, e);
    }
    let total = s.glyphs.1 - s.glyphs.0;
    if n == 0 || n >= total {
        return (None, None);
    }
    let rtl = c.runs[s.run as usize].rtl();
    let (a, b) = s.glyphs;
    let (head, tail) = if rtl { ((b - n, b), (a, b - n)) } else { ((a, a + n), (a + n, b)) };
    (Some(Seg { glyphs: head, w, hang: 0.0, spaces: 0, end, can_break: true, hyphen: false, ..*s }), Some(Seg { glyphs: tail, w: (s.w - w).max(0.0), ..*s }))
}

/// Espacios de un tramo que la justificacion puede ensanchar.
fn spaces_in(c: &InlineContent, s: &Seg) -> usize {
    if s.ty != ItemType::Text {
        return 0;
    }
    let Some(r) = c.runs.get(s.run as usize) else {
        return 0;
    };
    let g = &c.glyphs[s.glyphs.0 as usize..s.glyphs.1 as usize];
    g.iter().filter(|g| c.is_space(r, g)).count()
}

/// Quita los glifos que quedan fuera de la zona visible de una linea con puntos suspensivos.
/// El rectangulo no cambia: sigue siendo el del texto completo, como en Chrome.
fn cut_text(c: &InlineContent, mut item: LineItem, x: f32, justify: f32, cut: Option<(f32, f32, bool)>) -> LineItem {
    let Some((l, r, _)) = cut else { return item };
    let ItemKind::Text { run, start, end } = item.kind else {
        return item;
    };
    let ru = &c.runs[run as usize];
    let (mut x, mut a, mut b) = (x, end, start);
    for i in start..end {
        let g = &c.glyphs[i as usize];
        let w = g.advance + if c.is_space(ru, g) { justify } else { 0.0 };
        if x >= l - EPS && x + w <= r + EPS {
            a = a.min(i);
            b = i + 1;
        }
        x += w;
    }
    // El texto que se sustituye entero queda sin glifos.
    item.kind = ItemKind::Text { run, start: a.min(b), end: b };
    item
}
