//! `border-image` (CSS Backgrounds 3, 6): la imagen se corta en nueve trozos que ocupan las
//! esquinas, los lados y, con `fill`, el centro de la zona del borde.

use super::boxes::{border_widths, tile_size};
use super::{Painter, gradient, whole};
use crate::limits::MAX_TILES;
use crate::svg::SvgSize;
use rsm_css::ComputedStyle;
use rsm_css::values::*;
use rsm_gfx::{Image as Bitmap, Radii, Rect, Transform};
use rsm_layout::Rect as LRect;
use std::sync::Arc;

/// Un eje de un trozo: de donde sale en la imagen y donde va, en pixeles fisicos.
#[derive(Clone, Copy)]
struct Band {
    /// Principio y largo en la imagen, en sus propios pixeles.
    from: (f32, f32),
    /// Principio y largo en el destino.
    to: (f32, f32),
}

/// Copias de un trozo en un eje: principio y largo de cada una.
fn copies(mode: Repeat, start: f32, len: f32, tile: f32) -> Vec<(f32, f32)> {
    if !(len > 0.0 && tile > 0.0) {
        return Vec::new();
    }
    let many = |first: f32, step: f32, size: f32, n: f32| (0..(n.max(0.0) as usize).min(MAX_TILES)).map(|k| (first + step * k as f32, size)).collect();
    match mode {
        Repeat::Stretch | Repeat::NoRepeat => vec![(start, len)],
        Repeat::Repeat => {
            // Una copia en el centro y las demas a los lados, hasta cubrirlo.
            let middle = start + (len - tile) / 2.0;
            let first = middle - ((middle - start) / tile).ceil() * tile;
            let step = tile.max(1.0);
            many(first, step, tile, ((start + len - first) / step).ceil())
        }
        Repeat::Round => {
            let n = (len / tile).round().clamp(1.0, MAX_TILES as f32);
            many(start, len / n, len / n, n)
        }
        Repeat::Space => {
            // Solo copias enteras, con el hueco que sobra repartido tambien en los extremos.
            let n = (len / tile + 0.001).floor().min(MAX_TILES as f32);
            let gap = (len - n * tile) / (n + 1.0);
            many(start + gap, tile + gap, tile, n)
        }
    }
}

/// Cuanto sale de la caja de borde la imagen por cada lado (arriba, derecha, abajo, izquierda).
pub(super) fn outsets(st: &ComputedStyle) -> [f32; 4] {
    let s = &st.surround;
    if s.border_image_source == Image::None {
        return [0.0; 4];
    }
    let b = border_widths(st);
    let border = [b.t, b.r, b.b, b.l];
    std::array::from_fn(|k| match &s.border_image_outset.sides[k] {
        ImageSide::Number(n) => n * border[k],
        ImageSide::Length(l) => l.resolve_non_negative(0.0),
        ImageSide::Auto => 0.0,
    })
}

impl Painter<'_> {
    /// Pinta la imagen de borde de la caja `rect`. `false` si no hay ninguna que pintar, y
    /// entonces se ven los bordes de siempre. Las esquinas redondeadas no la recortan.
    pub(super) fn border_image(&mut self, st: &ComputedStyle, rect: LRect) -> bool {
        let s = &st.surround;
        let out = outsets(st);
        let area = LRect::new(rect.x - out[3], rect.y - out[0], rect.w + out[1] + out[3], rect.h + out[0] + out[2]);
        let (image, natural) = match &s.border_image_source {
            Image::None => return false,
            Image::Url(u) => match self.style_image(u) {
                Some((key, size)) => (Some(key), size),
                None => return false,
            },
            Image::Gradient(_) => (None, SvgSize::default()),
        };
        // Sin tamano propio, la imagen mide lo que la zona.
        let size = tile_size(&BgSize::AUTO, natural, area);
        let dest = self.snap(area);
        if !(size.0 > 0.0 && size.1 > 0.0) || dest.w <= 0.0 || dest.h <= 0.0 || !self.rec.visible(&dest) {
            return true;
        }
        // Cortes (arriba, derecha, abajo, izquierda), en pixeles de la imagen.
        let dim = [size.1, size.0, size.1, size.0];
        let slice: [f32; 4] = std::array::from_fn(|k| {
            let v = match &s.border_image_slice.sides[k] {
                ImageSide::Number(n) => *n,
                ImageSide::Length(l) => l.resolve_non_negative(dim[k]),
                ImageSide::Auto => dim[k],
            };
            v.clamp(0.0, dim[k])
        });
        // Anchos de la zona del borde, en px CSS.
        let b = border_widths(st);
        let border = [b.t, b.r, b.b, b.l];
        let extent = [area.h, area.w, area.h, area.w];
        let mut width: [f32; 4] = std::array::from_fn(|k| match &s.border_image_width.sides[k] {
            ImageSide::Number(n) => n * border[k],
            ImageSide::Length(l) => l.resolve_non_negative(extent[k]),
            // Como Chrome: el corte, tambien cuando la imagen no tiene tamano propio.
            ImageSide::Auto => slice[k],
        });
        let over = |avail: f32, sum: f32| if sum > avail { avail / sum } else { 1.0 };
        let f = over(area.w, width[1] + width[3]).min(over(area.h, width[0] + width[2]));
        width.iter_mut().for_each(|w| *w *= f);
        // Al pixel mas cercano, como Chrome: dos anchos que llenan la zona no dejan una rendija.
        let width = width.map(|w| (w * self.s).round());

        // Los tres tramos de cada eje: principio, medio y final.
        let bands = |start: f32, len: f32, near: f32, far: f32, size: f32, cut_near: f32, cut_far: f32| {
            let near = near.min(len);
            let far = far.min(len - near).max(0.0);
            [
                Band { from: (0.0, cut_near), to: (start, near) },
                Band { from: (cut_near, size - cut_near - cut_far), to: (start + near, len - near - far) },
                Band { from: (size - cut_far, cut_far), to: (start + len - far, far) },
            ]
        };
        let xs = bands(dest.x, dest.w, width[3], width[1], size.0, slice[3], slice[1]);
        let ys = bands(dest.y, dest.h, width[0], width[2], size.1, slice[0], slice[2]);

        // Cuanto se amplian los lados, que es lo que hereda el centro.
        let scale = |width: f32, cut: f32| (width > 0.0 && cut > 0.0).then_some(width / cut);
        let across = scale(width[0], slice[0]).or_else(|| scale(width[2], slice[2])).unwrap_or(self.s);
        let down = scale(width[3], slice[3]).or_else(|| scale(width[1], slice[1])).unwrap_or(self.s);

        let bitmap = match &image {
            Some(key) => {
                // La copia de la imagen, a la escala del trozo que mas la necesite: reducida como
                // un fondo si todos la reducen, y un dibujo vectorial rasterizado sin perder.
                let repeat = s.border_image_repeat;
                let stretched = |mode: Repeat, band: &Band| (mode == Repeat::Stretch).then(|| scale(band.to.1, band.from.1)).flatten();
                let k =
                    (0..4).filter_map(|k| scale(width[k], slice[k])).chain(stretched(repeat.x, &xs[1])).chain(stretched(repeat.y, &ys[1])).fold(0.0, f32::max);
                let k = if k > 0.0 { k } else { self.s };
                match self.bitmap(key, size.0 * k, size.1 * k) {
                    Some(bm) => Some(bm),
                    None => return true,
                }
            }
            None => None,
        };
        let repeat = s.border_image_repeat;
        let mut left = MAX_TILES;
        for (j, y) in ys.iter().enumerate() {
            for (i, x) in xs.iter().enumerate() {
                if (i == 1 && j == 1 && !s.border_image_slice.fill) || !(x.from.1 > 0.0 && y.from.1 > 0.0 && x.to.1 > 0.0 && y.to.1 > 0.0) {
                    continue;
                }
                // En un lado, la copia toma el grosor del borde y conserva su proporcion.
                let tile_w = match (i, j) {
                    (1, 1) => x.from.1 * across,
                    (1, _) => x.from.1 * y.to.1 / y.from.1,
                    _ => x.to.1,
                };
                let tile_h = match (i, j) {
                    (1, 1) => y.from.1 * down,
                    (_, 1) => y.from.1 * x.to.1 / x.from.1,
                    _ => y.to.1,
                };
                let columns = if i == 1 { copies(repeat.x, x.to.0, x.to.1, tile_w) } else { vec![x.to] };
                let rows = if j == 1 { copies(repeat.y, y.to.0, y.to.1, tile_h) } else { vec![y.to] };
                let region = Rect::new(x.to.0, y.to.0, x.to.1, y.to.1);
                if !self.rec.visible(&region) {
                    continue;
                }
                let depth = self.rec.depth();
                self.rec.push_clip(region, Radii::default());
                'rows: for &(ty, th) in &rows {
                    for &(tx, tw) in &columns {
                        // Los cantos, al pixel, como Chrome: sin suavizar y sin rendijas entre copias.
                        // La imagen se muestrea como si el trozo empezara donde dice la cuenta.
                        let exact = Rect::new(tx, ty, tw, th);
                        let (left_edge, top_edge) = (tx.round(), ty.round());
                        let tile = Rect::new(left_edge, top_edge, (tx + tw).round() - left_edge, (ty + th).round() - top_edge);
                        if !(tile.w > 0.0 && tile.h > 0.0) || !self.rec.visible(&tile) {
                            continue;
                        }
                        if left == 0 {
                            break 'rows;
                        }
                        left -= 1;
                        let cut = Rect::new(x.from.0, y.from.0, x.from.1, y.from.1);
                        match (&bitmap, &s.border_image_source) {
                            (Some(bm), _) => self.border_piece(st, bm, size, cut, exact, tile),
                            (None, Image::Gradient(g)) => self.border_gradient(st, g, size, cut, exact, tile),
                            _ => {}
                        }
                    }
                }
                self.rec.pop_to(depth);
            }
        }
        true
    }

    /// El trozo `cut` de un bitmap, que representa una imagen de `size`, puesto en `exact` y
    /// pintado dentro de `tile`.
    fn border_piece(&mut self, st: &ComputedStyle, bm: &Arc<Bitmap>, size: (f32, f32), cut: Rect, exact: Rect, tile: Rect) {
        let (kx, ky) = (bm.width as f32 / size.0, bm.height as f32 / size.1);
        let all = whole(bm);
        let (zx, zy) = (cut.w / exact.w, cut.h / exact.h);
        let (x, y) = (cut.x + (tile.x - exact.x) * zx, cut.y + (tile.y - exact.y) * zy);
        let src = Rect::new(x * kx, y * ky, tile.w * zx * kx, tile.h * zy * ky).intersect(&all);
        self.rec.image(bm, src, tile, Self::quality(st));
    }

    /// El trozo `cut` de un degradado de `size`, puesto en `exact`: se dibuja el degradado
    /// entero, de modo que ese trozo caiga en su sitio, y se recorta a `tile`.
    fn border_gradient(&mut self, st: &ComputedStyle, g: &Gradient, size: (f32, f32), cut: Rect, exact: Rect, tile: Rect) {
        let full = Rect::new(0.0, 0.0, size.0 * self.s, size.1 * self.s);
        let Some(paint) = gradient::build(g, full, self.s, st.resolve_color(&rsm_css::Color::Current)) else { return };
        let (kx, ky) = (exact.w / (cut.w * self.s), exact.h / (cut.h * self.s));
        let depth = self.rec.depth();
        self.rec.push_clip(tile, Radii::default());
        self.rec.push_transform(Transform::new(kx, 0.0, 0.0, ky, exact.x - cut.x * self.s * kx, exact.y - cut.y * self.s * ky));
        self.rec.rect(full, paint);
        self.rec.pop_to(depth);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tiles_of_each_repeat_mode() {
        assert_eq!(copies(Repeat::Stretch, 10.0, 100.0, 30.0), [(10.0, 100.0)]);
        // Centradas: la copia del medio queda en 45..75.
        assert_eq!(copies(Repeat::Repeat, 10.0, 100.0, 30.0), [(-15.0, 30.0), (15.0, 30.0), (45.0, 30.0), (75.0, 30.0), (105.0, 30.0)]);
        assert_eq!(copies(Repeat::Round, 0.0, 100.0, 30.0), [(0.0, 100.0 / 3.0), (100.0 / 3.0, 100.0 / 3.0), (200.0 / 3.0, 100.0 / 3.0)]);
        assert_eq!(copies(Repeat::Space, 0.0, 100.0, 30.0), [(2.5, 30.0), (35.0, 30.0), (67.5, 30.0)]);
        assert!(copies(Repeat::Space, 0.0, 20.0, 30.0).is_empty());
        assert!(copies(Repeat::Repeat, 0.0, 100.0, 0.0).is_empty());
    }
}
