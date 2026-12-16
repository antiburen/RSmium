//! Sombras, fondos y bordes de una caja.

use super::{Painter, gradient, whole};
use crate::limits::{MAX_LAYERS, MAX_TILES};
use crate::svg;
use crate::util;
use rsm_css::ComputedStyle;
use rsm_css::values::*;
use rsm_dom::NodeId;
use rsm_gfx::{BorderSide, Image as Bitmap, Path, Point, Radii, Rect};
use rsm_layout::{PaintItem, Rect as LRect, Sides};
use std::sync::Arc;

/// Grosor usado de los bordes: sin estilo no hay borde.
pub(crate) fn border_widths(st: &ComputedStyle) -> Sides {
    let s = &st.surround;
    let w = |style: BorderStyle, w: f32| if matches!(style, BorderStyle::None | BorderStyle::Hidden) { 0.0 } else { w.max(0.0) };
    Sides {
        t: w(s.border_top_style, s.border_top_width.0),
        r: w(s.border_right_style, s.border_right_width.0),
        b: w(s.border_bottom_style, s.border_bottom_width.0),
        l: w(s.border_left_style, s.border_left_width.0),
    }
}

/// Relleno, con los porcentajes referidos al ancho de la propia caja como aproximacion.
pub(crate) fn paddings(st: &ComputedStyle, base: f32) -> Sides {
    let s = &st.surround;
    let p = |l: &rsm_css::LengthPercentage| l.resolve_non_negative(base);
    Sides { t: p(&s.padding_top), r: p(&s.padding_right), b: p(&s.padding_bottom), l: p(&s.padding_left) }
}

fn inset(r: LRect, s: Sides) -> LRect {
    LRect::new(r.x + s.l, r.y + s.t, (r.w - s.l - s.r).max(0.0), (r.h - s.t - s.b).max(0.0))
}

/// Caja de referencia dentro de la caja de borde `r`.
pub(crate) fn reference_box(st: &ComputedStyle, r: LRect, b: BgBox) -> LRect {
    match b {
        BgBox::PaddingBox => inset(r, border_widths(st)),
        BgBox::ContentBox => inset(r, border_widths(st) + paddings(st, r.w)),
        _ => r,
    }
}

/// Radios de la caja de borde `r`, en pixeles fisicos.
pub(crate) fn outer_radii(st: &ComputedStyle, r: LRect, s: f32) -> Radii {
    let q = &st.surround;
    let c = [&q.border_top_left_radius, &q.border_top_right_radius, &q.border_bottom_right_radius, &q.border_bottom_left_radius];
    if c.iter().all(|p| p.x.is_zero() || p.y.is_zero()) {
        return Radii::default();
    }
    let v = c.map(|p| (p.x.resolve_non_negative(r.w) * s, p.y.resolve_non_negative(r.h) * s));
    Radii(v).normalized(&Rect::new(0.0, 0.0, r.w * s, r.h * s))
}

/// Radios del borde interior, dada la caja de relleno.
pub(crate) fn inner_radii(st: &ComputedStyle, padding_box: LRect, s: f32) -> Radii {
    let b = border_widths(st);
    let outer = LRect::new(0.0, 0.0, padding_box.w + b.l + b.r, padding_box.h + b.t + b.b);
    outer_radii(st, outer, s).adjusted([b.t * s, b.r * s, b.b * s, b.l * s])
}

/// Radios con los que se recorta el contenido, dada la caja de contenido.
pub(crate) fn content_radii(st: &ComputedStyle, content: LRect, s: f32) -> Radii {
    let e = border_widths(st) + paddings(st, content.w);
    let outer = LRect::new(0.0, 0.0, content.w + e.l + e.r, content.h + e.t + e.b);
    outer_radii(st, outer, s).adjusted([e.t * s, e.r * s, e.b * s, e.l * s])
}

pub(crate) fn border_style(s: BorderStyle) -> rsm_gfx::BorderStyle {
    use rsm_gfx::BorderStyle as G;
    match s {
        BorderStyle::None => G::None,
        BorderStyle::Hidden => G::Hidden,
        BorderStyle::Dotted => G::Dotted,
        BorderStyle::Dashed => G::Dashed,
        BorderStyle::Solid => G::Solid,
        BorderStyle::Double => G::Double,
        BorderStyle::Groove => G::Groove,
        BorderStyle::Ridge => G::Ridge,
        BorderStyle::Inset => G::Inset,
        BorderStyle::Outset => G::Outset,
    }
}

/// Icono de mascara declarado con `mask-image`: solo se admiten URL absolutas, porque la
/// propiedad renombrada no conserva la URL de su hoja.
fn mask_url(st: &ComputedStyle) -> Option<Option<String>> {
    let v = st.custom.get("--rsm-mask-image").or_else(|| st.custom.get("--rsm-mask"))?;
    let v = v.trim();
    if v.is_empty() || v.starts_with("none") || v.contains("gradient(") {
        return None;
    }
    let inner = v.strip_prefix("url(").and_then(|r| r.rfind(')').map(|e| r[..e].trim().trim_matches(['"', '\''])));
    let ok = inner.filter(|u| u.starts_with("data:") || u.starts_with("https://") || u.starts_with("http://"));
    Some(ok.map(|u| u.replace("\\\"", "\"").replace("\\'", "'")))
}

impl Painter<'_> {
    /// Fondo del lienzo: el de la raiz o el del `<body>`, sobre todo el viewport.
    pub(super) fn canvas_background(&mut self, st: &ComputedStyle, i: &PaintItem) {
        let Some((n, _)) = self.v.layout.paint_source(i) else { return };
        // Las imagenes se colocan respecto a la caja de la raiz, que se desplaza con la pagina.
        let root = self.doc.document_element().and_then(|r| self.v.layout.bounding_client_rect(r)).unwrap_or(i.rect);
        let m = self.doc.document_element().map(|r| self.v.layout.scroll_metrics(r)).unwrap_or_default();
        let area = LRect::new(root.x.min(-m.left), root.y.min(-m.top), m.width.max(i.rect.w), m.height.max(i.rect.h));
        // Se pinta el documento entero y no solo lo visible: asi el fondo se mueve con el.
        let whole = LRect::new(area.x, area.y, area.w.max(i.rect.w), area.h.max(i.rect.h)).union(i.rect);
        self.background(st, area, Some(n), Some(whole), None, Radii::default());
    }

    /// Sombras, fondo y bordes. `ends` indica si la caja tiene sus bordes izquierdo y derecho.
    pub(super) fn decorate(&mut self, st: &ComputedStyle, rect: LRect, node: Option<NodeId>, ends: (bool, bool), on_canvas: bool, letters: Option<Path>) {
        let r = self.snap(rect);
        if r.w <= 0.0 && r.h <= 0.0 {
            return;
        }
        let mut radii = outer_radii(st, rect, self.s);
        if !ends.0 {
            (radii.0[0], radii.0[3]) = ((0.0, 0.0), (0.0, 0.0));
        }
        if !ends.1 {
            (radii.0[1], radii.0[2]) = ((0.0, 0.0), (0.0, 0.0));
        }
        for sh in st.effects.box_shadow.iter().rev().filter(|s| !s.inset).take(MAX_LAYERS) {
            let c = util::color(st.resolve_color(&sh.color));
            self.rec.shadow(r, radii, Point::new(sh.x * self.s, sh.y * self.s), sh.blur * self.s, sh.spread * self.s, c, false);
        }
        if !on_canvas {
            match mask_url(st) {
                Some(icon) => self.mask(st, rect, icon),
                None => self.background(st, rect, node, None, letters, radii),
            }
        }
        let b = border_widths(st);
        let mut w = [self.line(b.t), self.line(b.r), self.line(b.b), self.line(b.l)];
        if !ends.0 {
            w[3] = 0.0;
        }
        if !ends.1 {
            w[1] = 0.0;
        }
        let pad = Rect::new(r.x + w[3], r.y + w[0], (r.w - w[1] - w[3]).max(0.0), (r.h - w[0] - w[2]).max(0.0));
        for sh in st.effects.box_shadow.iter().rev().filter(|s| s.inset).take(MAX_LAYERS) {
            let c = util::color(st.resolve_color(&sh.color));
            self.rec.shadow(pad, radii.adjusted(w), Point::new(sh.x * self.s, sh.y * self.s), sh.blur * self.s, sh.spread * self.s, c, true);
        }
        // En una tabla con bordes fundidos, los pinta la tabla de una vez.
        let fused = st.inherited.border_collapse == BorderCollapse::Collapse
            && matches!(
                st.layout.display,
                Display::Table
                    | Display::InlineTable
                    | Display::TableCell
                    | Display::TableRow
                    | Display::TableRowGroup
                    | Display::TableHeaderGroup
                    | Display::TableFooterGroup
                    | Display::TableColumn
                    | Display::TableColumnGroup
            );
        if fused || w.iter().all(|w| *w <= 0.0) {
            return;
        }
        let q = &st.surround;
        let visited = node.and_then(|n| self.visited(n));
        let colors = [&q.border_top_color, &q.border_right_color, &q.border_bottom_color, &q.border_left_color];
        let styles = [q.border_top_style, q.border_right_style, q.border_bottom_style, q.border_left_style];
        let side = |k: usize| BorderSide {
            width: w[k],
            color: visited.as_ref().map_or_else(|| util::color(st.resolve_color(colors[k])), |v| util::color(v.border_colors[k])),
            style: border_style(styles[k]),
        };
        let sides = [side(0), side(1), side(2), side(3)];
        if sides.iter().any(|s| s.width > 0.0 && s.color.a > 0) {
            self.rec.border(r, radii, sides);
        }
    }

    /// Elemento que es un icono: su fondo recortado por la imagen de mascara.
    fn mask(&mut self, st: &ComputedStyle, rect: LRect, icon: Option<String>) {
        let Some(url) = icon else { return };
        let color = util::color(st.resolve_color(&st.background.background_color));
        let u = UrlRef { url: url.into(), base: None };
        let Some((key, size)) = self.style_image(&u) else { return };
        if color.a == 0 {
            return;
        }
        let (nw, nh) = size.concrete();
        let area = reference_box(st, rect, BgBox::BorderBox);
        // Como `mask-size: contain` centrado, que es como se usan los iconos.
        let k = (area.w / nw.max(0.01)).min(area.h / nh.max(0.01));
        let sized = st.custom.get("--rsm-mask-size").is_some();
        let (w, h) = if sized || nw > area.w || nh > area.h { (nw * k, nh * k) } else { (nw, nh) };
        let dest = self.snap(LRect::new(area.x + (area.w - w) / 2.0, area.y + (area.h - h) / 2.0, w, h));
        let Some(b) = self.bitmap(&key, dest.w, dest.h) else { return };
        let id = (Arc::as_ptr(&b) as usize, [color.r, color.g, color.b, color.a]);
        let tinted = match self.canvas.tinted.get(&id).filter(|t| Arc::ptr_eq(&t.0, &b)) {
            Some(t) => t.1.clone(),
            None => {
                let mut px = b.data.to_vec();
                let c = [u32::from(color.b), u32::from(color.g), u32::from(color.r), 255];
                for p in px.as_chunks_mut::<4>().0 {
                    let a = u32::from(p[3]) * u32::from(color.a) / 255;
                    *p = c.map(|v| (v * a / 255) as u8);
                }
                let Some(t) = Bitmap::new(b.width, b.height, px) else { return };
                if self.canvas.tinted.len() > 512 {
                    self.canvas.tinted.clear();
                }
                self.canvas.tinted.insert(id, (b.clone(), t.clone()));
                t
            }
        };
        self.rec.image(&tinted, whole(&tinted), dest, Self::quality(st));
    }

    /// Color e imagenes de fondo. `fixed` es el viewport cuando el fondo es el del lienzo.
    fn background(&mut self, st: &ComputedStyle, rect: LRect, node: Option<NodeId>, canvas: Option<LRect>, letters: Option<Path>, radii: Radii) {
        let bg = &st.background;
        let n = bg.background_image.len().clamp(1, MAX_LAYERS);
        let mut color = util::color(st.resolve_color(&bg.background_color));
        if let Some(v) = node.and_then(|n| self.visited(n)) {
            color = util::color(v.background_color);
        }
        let none = bg.background_image.iter().all(|i| *i == Image::None);
        if color.a == 0 && none {
            return;
        }
        let b = border_widths(st);
        let (view_w, view_h) = self.v.env.css_size();
        let view = LRect::new(0.0, 0.0, view_w, view_h);
        let clip_of = |k: usize| bg.background_clip.cycle(k).copied().unwrap_or(BgBox::BorderBox);
        // Zona pintada y sus radios para una capa.
        let zone = |p: &Self, k: usize| -> (Rect, Radii) {
            if let Some(v) = canvas {
                return (p.snap(v), Radii::default());
            }
            let kind = clip_of(k);
            let q = p.snap(reference_box(st, rect, kind));
            let d = match kind {
                BgBox::PaddingBox => b,
                BgBox::ContentBox => b + paddings(st, rect.w),
                _ => Sides::default(),
            };
            (q, radii.adjusted([d.t * p.s, d.r * p.s, d.b * p.s, d.l * p.s]))
        };
        let text = letters.filter(|_| clip_of(n - 1) == BgBox::Text);
        if let Some(p) = &text {
            self.rec.push_clip_path(p.clone(), rsm_gfx::FillRule::NonZero);
        }
        if color.a > 0 {
            let (q, rr) = zone(self, n - 1);
            self.rec.rounded_rect(q, rr, color);
        }
        for k in (0..n).rev() {
            let Some(image) = bg.background_image.get(k).filter(|i| **i != Image::None) else { continue };
            let (clip, rr) = zone(self, k);
            if clip.w <= 0.0 || clip.h <= 0.0 || !self.rec.visible(&clip) {
                continue;
            }
            let fixed = bg.background_attachment.cycle(k) == Some(&BgAttachment::Fixed);
            self.rec.rigid |= fixed;
            let origin = bg.background_origin.cycle(k).copied().unwrap_or(BgBox::PaddingBox);
            let area = if fixed {
                view
            } else if canvas.is_some() {
                reference_box(st, rect, BgBox::BorderBox)
            } else {
                reference_box(st, rect, origin)
            };
            // Tamano natural de la imagen en px CSS.
            let natural = match image {
                Image::Url(u) => match self.style_image(u) {
                    Some((key, s)) => Some((key, s)),
                    None => continue,
                },
                _ => None,
            };
            let size = natural.as_ref().map(|n| n.1).unwrap_or_default();
            let (mut tw, mut th) = tile_size(bg.background_size.cycle(k).unwrap_or(&BgSize::AUTO), size, area);
            if !(tw > 0.0 && th > 0.0) {
                continue;
            }
            let rep = bg.background_repeat.cycle(k).copied().unwrap_or(RepeatStyle { x: Repeat::Repeat, y: Repeat::Repeat });
            if rep.x == Repeat::Round {
                tw = area.w / (area.w / tw).round().max(1.0);
            }
            if rep.y == Repeat::Round {
                th = area.h / (area.h / th).round().max(1.0);
            }
            let px = bg.background_position_x.cycle(k).map_or(0.0, |p| p.resolve(area.w - tw));
            let py = bg.background_position_y.cycle(k).map_or(0.0, |p| p.resolve(area.h - th));
            // Posiciones de las copias en un eje: (primera, paso, cuantas).
            let s = self.s;
            let axis = |rep: Repeat, start: f32, tile: f32, a0: f32, alen: f32, c0: f32, clen: f32| -> (f32, f32, usize) {
                match rep {
                    Repeat::NoRepeat => (start, tile, 1),
                    Repeat::Space if alen >= tile * 2.0 => {
                        let count = (alen / tile).floor();
                        let gap = (alen - count * tile) / (count - 1.0);
                        (a0, tile + gap, count as usize)
                    }
                    Repeat::Space => (start, tile, 1),
                    _ => {
                        let step = tile.max(1.0);
                        let first = start - ((start - c0) / step).ceil() * step;
                        (first, step, (((c0 + clen - first) / step).ceil().max(1.0) as usize).min(MAX_TILES))
                    }
                }
            };
            let (tw, th) = if matches!(image, Image::Url(_)) { ((tw * s).round().max(1.0), (th * s).round().max(1.0)) } else { (tw * s, th * s) };
            let (x0, y0) = ((area.x + px) * s, (area.y + py) * s);
            let vis = self.rec.clip_to_view(&clip);
            let (fx, sx, nx) = axis(rep.x, x0.round(), tw, area.x * s, area.w * s, vis.x, vis.w);
            let (fy, sy, ny) = axis(rep.y, y0.round(), th, area.y * s, area.h * s, vis.y, vis.h);
            let depth = self.rec.depth();
            self.rec.push_clip(clip, rr);
            match (image, natural) {
                (Image::Url(_), Some((key, _))) => {
                    if let Some(bm) = self.bitmap(&key, tw, th) {
                        self.tiles(&bm, st, (tw, th), (fx, sx, nx), (fy, sy, ny));
                    }
                }
                (Image::Gradient(g), _) => {
                    let mut left = MAX_TILES;
                    'rows: for j in 0..ny {
                        for i in 0..nx {
                            let t = Rect::new(fx + sx * i as f32, fy + sy * j as f32, tw, th);
                            if !self.rec.visible(&t) {
                                continue;
                            }
                            if left == 0 {
                                break 'rows;
                            }
                            left -= 1;
                            let color = st.resolve_color(&rsm_css::Color::Current);
                            if let Some(p) = gradient::build(g, t, s, color) {
                                self.rec.rect(t, p);
                            }
                        }
                    }
                }
                _ => {}
            }
            self.rec.pop_to(depth);
        }
        if text.is_some() {
            self.rec.pop();
        }
    }

    /// Copias de una imagen de fondo. Si son muchas y pequenas, se agrupan en un mosaico.
    fn tiles(&mut self, bm: &Arc<Bitmap>, st: &ComputedStyle, size: (f32, f32), x: (f32, f32, usize), y: (f32, f32, usize)) {
        let q = Self::quality(st);
        let (mut bm, mut size, mut x, mut y) = (bm.clone(), size, x, y);
        let exact = bm.width as f32 == size.0 && bm.height as f32 == size.1 && x.1 == size.0 && y.1 == size.1;
        if exact && x.2 * y.2 > 16 && bm.width.max(bm.height) <= 128 {
            let (kx, ky) = ((256 / bm.width).clamp(1, x.2 as u32), (256 / bm.height).clamp(1, y.2 as u32));
            let id = (Arc::as_ptr(&bm) as usize, kx, ky);
            let big = match self.canvas.tiles.get(&id).filter(|t| Arc::ptr_eq(&t.0, &bm)) {
                Some(t) => Some(t.1.clone()),
                None => {
                    let (w, h) = (bm.width as usize, bm.height as usize);
                    let mut px = vec![0u8; w * kx as usize * h * ky as usize * 4];
                    for (row, out) in px.chunks_exact_mut(w * kx as usize * 4).enumerate() {
                        let src = &bm.data[(row % h) * w * 4..(row % h + 1) * w * 4];
                        out.chunks_exact_mut(w * 4).for_each(|c| c.copy_from_slice(src));
                    }
                    let big = Bitmap::new(bm.width * kx, bm.height * ky, px);
                    if self.canvas.tiles.len() > 256 {
                        self.canvas.tiles.clear();
                    }
                    if let Some(b) = &big {
                        self.canvas.tiles.insert(id, (bm.clone(), b.clone()));
                    }
                    big
                }
            };
            if let Some(big) = big {
                size = (size.0 * kx as f32, size.1 * ky as f32);
                x = (x.0, size.0, x.2.div_ceil(kx as usize));
                y = (y.0, size.1, y.2.div_ceil(ky as usize));
                bm = big;
            }
        }
        let mut left = MAX_TILES;
        for j in 0..y.2 {
            for i in 0..x.2 {
                let t = Rect::new(x.0 + x.1 * i as f32, y.0 + y.1 * j as f32, size.0, size.1);
                if self.rec.visible(&t) && left > 0 {
                    left -= 1;
                    self.rec.image(&bm, whole(&bm), t, q);
                }
            }
        }
    }
}

/// Tamano de una copia de la imagen de fondo, en px CSS.
fn tile_size(size: &BgSize, n: svg::SvgSize, area: LRect) -> (f32, f32) {
    let ratio = n.ratio.or(match (n.width, n.height) {
        (Some(w), Some(h)) if h > 0.0 => Some(w / h),
        _ => None,
    });
    let fit = |cover: bool| match ratio {
        Some(r) if (area.w / area.h.max(1e-6) > r) == cover => (area.w, area.w / r),
        Some(r) => (area.h * r, area.h),
        None => (area.w, area.h),
    };
    match size {
        BgSize::Cover => fit(true),
        BgSize::Contain => fit(false),
        BgSize::Size(w, h) => match (w.resolve(area.w).map(|v| v.max(0.0)), h.resolve(area.h).map(|v| v.max(0.0))) {
            (Some(w), Some(h)) => (w, h),
            (Some(w), None) => (w, ratio.map_or(n.height.unwrap_or(area.h), |r| w / r)),
            (None, Some(h)) => (ratio.map_or(n.width.unwrap_or(area.w), |r| h * r), h),
            (None, None) => match (n.width, n.height, ratio) {
                (Some(w), Some(h), _) => (w, h),
                (Some(w), None, Some(r)) => (w, w / r),
                (None, Some(h), Some(r)) => (h * r, h),
                (w, h, None) => (w.unwrap_or(area.w), h.unwrap_or(area.h)),
                (None, None, Some(_)) => fit(false),
            },
        },
    }
}
