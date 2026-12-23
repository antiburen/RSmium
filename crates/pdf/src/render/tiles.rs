//! Patrones (8.7.3): de sombreado y de teselas. La celda de un patron de teselas se graba una
//! vez y se copia a cada tesela, cobrada antes de grabarla por donde cae en la pagina.

use super::*;

impl Painter<'_> {
    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_pattern(
        &mut self,
        pat: &Object,
        area: Path,
        rule: FillRule,
        pc: &PaintColor,
        alpha: f64,
        res: Option<&Dict>,
        frame: &Frame,
    ) -> Result<(), Error> {
        let pref = pat.as_ref();
        let o = self.doc.resolve(pat)?;
        let Some(d) = o.as_dict() else { return Ok(()) };
        let matrix = get_matrix(self.doc, d, "Matrix");
        let to_dev = concat(&matrix, &frame.base);
        if !finite(&to_dev) || invert(&to_dev).is_none() {
            return Ok(());
        }
        match self.doc.get_key(d, "PatternType")?.and_then(|t| t.as_int()) {
            Some(2) => {
                let Some(sh) = d.get("Shading") else { return Ok(()) };
                let Some(sh) = self.shading(sh, res)? else { return Ok(()) };
                let region = area.bounds();
                self.with_blend(alpha, region, |s| s.paint_shading(&sh, &to_dev, area, rule == FillRule::EvenOdd))??;
                Ok(())
            }
            Some(1) => {
                let Some(s) = o.as_stream() else { return Ok(()) };
                self.paint_tiling(pref, s, &to_dev, area, rule, pc, alpha, frame)
            }
            _ => Ok(()),
        }
    }

    #[allow(clippy::too_many_arguments)]
    pub(super) fn paint_tiling(
        &mut self,
        pref: Option<Ref>,
        s: &crate::object::Stream,
        to_dev: &M,
        area: Path,
        rule: FillRule,
        pc: &PaintColor,
        alpha: f64,
        frame: &Frame,
    ) -> Result<(), Error> {
        let d = &s.dict;
        let Some(bbox) = get_rect(self.doc, d, "BBox") else { return Ok(()) };
        let xs = self.doc.get_key(d, "XStep")?.and_then(|v| v.as_f64()).unwrap_or(0.0);
        let ys = self.doc.get_key(d, "YStep")?.and_then(|v| v.as_f64()).unwrap_or(0.0);
        if xs.abs() < 1e-6 || ys.abs() < 1e-6 || !xs.is_finite() || !ys.is_finite() {
            return Ok(());
        }
        let uncolored = self.doc.get_key(d, "PaintType")?.and_then(|v| v.as_int()) == Some(2);
        if pref.is_some_and(|r| self.forms.contains(&r)) || self.forms.len() >= self.doc.limits().max_form_depth {
            return Err(Error::Syntax("patron recursivo", 0));
        }
        let Some(inv) = invert(to_dev) else { return Ok(()) };
        // Teselas que cubren el area (en el espacio del patron).
        let pb = area.bounds().intersect(&Rect::new(0.0, 0.0, self.size.0 as f32, self.size.1 as f32));
        if pb.is_empty() || !pb.is_finite() {
            return Ok(());
        }
        let corners = [(pb.x, pb.y), (pb.right(), pb.y), (pb.x, pb.bottom()), (pb.right(), pb.bottom())].map(|(x, y)| apply(&inv, x as f64, y as f64));
        let (minx, maxx) = corners.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.0), b.max(p.0)));
        let (miny, maxy) = corners.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
        let (xs_a, ys_a) = (xs.abs(), ys.abs());
        let i0 = ((minx - bbox[2]) / xs_a).floor();
        let i1 = ((maxx - bbox[0]) / xs_a).ceil();
        let j0 = ((miny - bbox[3]) / ys_a).floor();
        let j1 = ((maxy - bbox[1]) / ys_a).ceil();
        let count = (i1 - i0 + 1.0).max(0.0) * (j1 - j0 + 1.0).max(0.0);
        if !count.is_finite() || count > MAX_TILES as f64 {
            self.skipped += 1;
            return Ok(());
        }
        // La celda se pinta una vez, en el dispositivo, para la tesela (0, 0).
        let data = self.doc.shared_stream_bytes(s)?;
        let cell_res = inherit(self.doc.get_key(d, "Resources")?, frame);
        let key = res_key(d.get("Resources"), pref, frame.res_key);
        let mut sub = Painter::new(self.doc, self.fonts, *to_dev, self.size);
        sub.ops = self.ops;
        sub.forms = self.forms.clone();
        sub.forms.push(pref.unwrap_or(Ref::new(u32::MAX, 0)));
        sub.masks = self.masks;
        sub.font_cache = std::mem::take(&mut self.font_cache);
        sub.programs = std::mem::take(&mut self.programs);
        sub.direct_fonts = std::mem::take(&mut self.direct_fonts);
        sub.shadings = std::mem::take(&mut self.shadings);
        sub.oc_off = self.oc_off.clone();
        if uncolored {
            let rgb = pc.rgb();
            let c = PaintColor { cs: Rc::new(ColorSpace::Rgb), comps: rgb.iter().map(|&v| v as f64).collect(), pattern: None };
            sub.gs.fill = c.clone();
            sub.gs.stroke = c;
        }
        sub.clip(rect_path(&bbox, to_dev), FillRule::NonZero)?;
        let r = sub.run(&data, Frame { resources: cell_res, res_key: key, base: *to_dev, uncolored: uncolored || frame.uncolored });
        sub.close_all();
        self.ops = sub.ops;
        self.masks = sub.masks;
        self.skipped += sub.skipped;
        self.font_cache = std::mem::take(&mut sub.font_cache);
        self.programs = std::mem::take(&mut sub.programs);
        self.direct_fonts = std::mem::take(&mut sub.direct_fonts);
        self.shadings = std::mem::take(&mut sub.shadings);
        r?;
        let cell = sub.b.finish();
        if cell.items.is_empty() {
            return Ok(());
        }
        let layer = alpha < 1.0 || self.gs.blend != BlendMode::Normal;
        if layer {
            self.charge_layer(self.gs.clip.intersect(&area.bounds()), self.gs.blend)?;
        }
        self.b.push_clip_path(area, rule);
        if layer {
            self.b.push_layer(alpha as f32, self.gs.blend, Vec::new());
        }
        // Lo que cuesta rasterizar una copia de la celda: lo fijo (elementos y puntos) y, por
        // cada elemento, su caja en el dispositivo (recortada a la celda), que en cada tesela se
        // mide donde cae en la pagina.
        let cell_box = rect_path(&bbox, to_dev).bounds();
        let (fixed, boxes) = cell_boxes(&cell.items, &cell_box);
        let mut ids = HashMap::new();
        let mut j = j0;
        let mut result = Ok(());
        'tiles: while j <= j1 {
            let mut i = i0;
            while i <= i1 {
                let (dx, dy) = (to_dev[0] * i * xs + to_dev[2] * j * ys, to_dev[1] * i * xs + to_dev[3] * j * ys);
                // Se cobra antes de grabar: una tesela sola ya puede costar mas que la pagina.
                let area: f64 = boxes.iter().map(|(b, k)| *k * self.area_px(b.translate(dx as f32, dy as f32).intersect(&pb))).sum();
                let fits = if self.b.len() + cell.items.len() + 2 > MAX_ITEMS { Err(Error::Limit("elementos de la pagina")) } else { Ok(()) };
                if let Err(e) = fits.and_then(|()| self.charge(fixed + (area / AREA_PER_STEP) as u64)) {
                    result = Err(e);
                    break 'tiles;
                }
                self.b.push_transform(Transform::translate(dx as f32, dy as f32));
                for it in &cell.items {
                    let it = match it {
                        Item::Image { image, dest, src, quality } => {
                            let Some(img) = cell.images.get(image.0 as usize) else { continue };
                            let id = *ids.entry(image.0).or_insert_with(|| self.b.image(img));
                            Item::Image { image: id, dest: *dest, src: *src, quality: *quality }
                        }
                        Item::Glyphs { .. } => continue,
                        other => other.clone(),
                    };
                    self.b.push(it);
                }
                self.b.pop_transform();
                if let Err(e) = self.check_items() {
                    result = Err(e);
                    break 'tiles;
                }
                i += 1.0;
            }
            j += 1.0;
        }
        if layer {
            self.b.pop_layer();
        }
        self.b.pop_clip();
        result
    }
}

/// Coste fijo de una copia de los elementos de una celda de patron (uno por elemento mas los
/// puntos de sus trazados) y la caja en el dispositivo de cada uno que pinta, recortada a `cell`,
/// con su peso (las imagenes cuentan doble, como al pintarlas fuera de un patron, y las capas
/// [`LAYER_WEIGHT`] o [`BLEND_LAYER_WEIGHT`] veces la caja del recorte en que se abren). Los glifos no se copian a las
/// teselas.
fn cell_boxes(items: &[Item], cell: &Rect) -> (u64, Vec<(Rect, f64)>) {
    let mut stack = vec![Transform::IDENTITY];
    let mut clips = vec![*cell];
    let mut fixed = 0u64;
    let mut boxes = Vec::new();
    for it in items {
        let top = *stack.last().expect("nunca vacia");
        let clip = *clips.last().expect("nunca vacia");
        match it {
            Item::Glyphs { .. } => continue,
            Item::PushTransform(t) => stack.push(top.pre(t)),
            Item::PopTransform if stack.len() > 1 => {
                stack.pop();
            }
            Item::PopClip if clips.len() > 1 => {
                clips.pop();
            }
            _ => {}
        }
        fixed += 1;
        if let Item::FillPath { path, .. } | Item::StrokePath { path, .. } | Item::PushClipPath(path, _) = it {
            fixed += path.points.len() as u64;
        }
        // Un recorte de trazado se rasteriza como un relleno (uno rectangular, casi gratis); un
        // trazo, con su grosor; una capa, en todo el recorte en que se abre.
        let b = match it {
            Item::PushClipPath(path, _) => Some(path.bounds()),
            Item::PushClipRect(r) | Item::PushClipRoundedRect(r, _) => Some(*r),
            Item::PushLayer { blend, .. } => {
                if !clip.is_empty() && clip.is_finite() {
                    boxes.push((clip, layer_weight(*blend)));
                }
                None
            }
            // Un filtro cuesta una pasada por cada paso sobre todo el recorte.
            Item::PushFilter(g) => {
                if !clip.is_empty() && clip.is_finite() {
                    boxes.push((clip, g.steps.len() as f64));
                }
                None
            }
            _ => it.bounds(),
        };
        if let Some(b) = b {
            let b = top.map_rect(&b).intersect(cell);
            if matches!(it, Item::PushClipPath(..) | Item::PushClipRect(_) | Item::PushClipRoundedRect(..)) {
                clips.push(b.intersect(&clip));
            }
            if !b.is_empty() && b.is_finite() && !matches!(it, Item::PushClipRect(_) | Item::PushClipRoundedRect(..)) {
                boxes.push((b, if matches!(it, Item::Image { .. }) { 2.0 } else { 1.0 }));
            }
        }
    }
    (fixed, boxes)
}
