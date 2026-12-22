//! Capas de opacidad y mezcla, grupos y mascaras suaves (11.3 a 11.6): cada capa se cobra por
//! el area en que se rasteriza (el recorte en que se abre, acotado a lo que pinta si se sabe).

use super::*;

impl Painter<'_> {
    /// Cobra una capa que se rasteriza en `region` (en el dispositivo): se crea vacia en toda
    /// ella y luego se compone sobre lo de debajo.
    pub(super) fn charge_layer(&self, region: Rect, blend: BlendMode) -> Result<(), Error> {
        self.charge(1 + (layer_weight(blend) * self.area_px(region) / AREA_PER_STEP) as u64)
    }

    /// Pinta con una capa de opacidad o mezcla si hace falta. `region` es la caja en el
    /// dispositivo de lo que pinta `f`: la capa se recorta a ella (fuera, la capa es transparente
    /// y ningun modo de mezcla cambia lo de debajo), asi que solo se rasteriza y se cobra ahi.
    pub(super) fn with_blend<R>(&mut self, alpha: f64, region: Rect, f: impl FnOnce(&mut Self) -> R) -> Result<R, Error> {
        let layer = alpha < 1.0 || self.gs.blend != BlendMode::Normal;
        if layer {
            // Un pixel de margen para el suavizado de los bordes.
            let region = region.inflate(1.0, 1.0).intersect(&self.gs.clip);
            self.charge_layer(region, self.gs.blend)?;
            self.b.push_clip_rect(region);
            self.b.push_layer(alpha.clamp(0.0, 1.0) as f32, self.gs.blend, Vec::new());
        }
        let r = f(self);
        if layer {
            self.b.pop_layer();
            self.b.pop_clip();
        }
        Ok(r)
    }

    pub(super) fn set_soft_mask(&mut self, m: &Dict, res: Option<&Dict>) -> Result<(), Error> {
        let doc = self.doc;
        let group = m.get("G").cloned().unwrap_or_default();
        let luminosity = !doc.get_key(m, "S")?.is_some_and(|s| s.is_name("Alpha"));
        let bc: Option<Vec<f64>> = doc.get_key(m, "BC")?.and_then(|bc| bc.as_array().map(|a| a.iter().map(num).collect()));
        let backdrop = bc.map(|c| {
            // El color de fondo va en el espacio del grupo.
            let cs = doc
                .resolve(&group)
                .ok()
                .and_then(|g| g.as_dict().and_then(|gd| gd.get("Group").cloned()))
                .and_then(|gr| doc.resolve(&gr).ok())
                .and_then(|gr| gr.as_dict().and_then(|gd| gd.get("CS").cloned()))
                .and_then(|cs| ColorSpace::parse(doc, &cs, res).ok())
                .unwrap_or(match c.len() {
                    1 => ColorSpace::Gray,
                    4 => ColorSpace::Cmyk,
                    _ => ColorSpace::Rgb,
                });
            cs.to_rgb(&c)
        });
        let transfer = m.get("TR").cloned().filter(|t| !doc.resolve(t).is_ok_and(|t| t.is_name("Identity")));
        let sm = Rc::new(SoftMask { group, luminosity, backdrop, transfer, ctm: self.gs.ctm });
        // La capa del contenido, la de la mascara y su imagen, en el recorte actual.
        if self.masks < MAX_SOFT_MASKS {
            self.charge_layer(self.gs.clip, BlendMode::Normal)?;
            self.charge_layer(self.gs.clip, BlendMode::Normal)?;
        }
        if self.masks < MAX_SOFT_MASKS && self.push_open(Open::Masked(sm.clone())) {
            self.masks += 1;
            self.b.push_layer(1.0, BlendMode::Normal, Vec::new());
            self.gs.smask = Some(sm);
        } else {
            self.skipped += 1;
        }
        Ok(())
    }

    /// Rasteriza una mascara suave al tamano de la pagina (reducido si es grande) como alfa.
    pub(super) fn mask_image(&mut self, m: &SoftMask) -> Option<Arc<Image>> {
        let (w, h) = self.size;
        let mut f = 1u32;
        while (w.div_ceil(f) as u64) * (h.div_ceil(f) as u64) > MAX_MASK_PIXELS {
            f += 1;
        }
        let (mw, mh) = (w.div_ceil(f), h.div_ceil(f));
        let sx = mw as f64 / w as f64;
        let sy = mh as f64 / h as f64;
        let ctm = concat(&m.ctm, &[sx, 0.0, 0.0, sy, 0.0, 0.0]);
        let mut sub = Painter::new(self.doc, self.fonts, ctm, (mw, mh));
        sub.masks = MAX_SOFT_MASKS;
        sub.ops = self.ops;
        sub.forms = self.forms.clone();
        sub.font_cache = std::mem::take(&mut self.font_cache);
        sub.programs = std::mem::take(&mut self.programs);
        sub.direct_fonts = std::mem::take(&mut self.direct_fonts);
        sub.shadings = std::mem::take(&mut self.shadings);
        sub.oc_off = self.oc_off.clone();
        if m.luminosity {
            let bc = m.backdrop.unwrap_or([0.0; 3]);
            sub.b.rect(Rect::new(0.0, 0.0, mw as f32, mh as f32), color(bc, 1.0));
        }
        let group = self.doc.resolve(&m.group).ok();
        let r = match group.as_ref().and_then(Object::as_stream) {
            Some(s) => sub.draw_form(m.group.as_ref(), s, &Frame { resources: None, res_key: None, base: ctm, uncolored: false }),
            None => Ok(()),
        };
        sub.close_all();
        self.ops = sub.ops;
        self.skipped += sub.skipped;
        self.font_cache = std::mem::take(&mut sub.font_cache);
        self.programs = std::mem::take(&mut sub.programs);
        self.direct_fonts = std::mem::take(&mut sub.direct_fonts);
        self.shadings = std::mem::take(&mut sub.shadings);
        if r.is_err() {
            return None;
        }
        let list = sub.b.finish();
        // Rasterizar la mascara: su lista entera sobre su tamano.
        if self.charge(list.items.len() as u64 + (mw as f64 * mh as f64 / AREA_PER_STEP) as u64).is_err() {
            return None;
        }
        let renderer = rsm_gfx::Renderer::new(rsm_gfx::RenderOptions { threads: 1, ..Default::default() }, 1 << 20, 1 << 20);
        let mut buf = vec![0u8; mw as usize * mh as usize * 4];
        renderer.render(&list, &mut buf, mw, mh, mw as usize * 4, &[rsm_gfx::IRect::new(0, 0, mw as i32, mh as i32)]);
        let tr = m.transfer.as_ref().and_then(|t| crate::function::Function::parse(self.doc, t).ok());
        let mut out = Vec::new();
        let lut: Vec<u8> = (0..256)
            .map(|i| match &tr {
                Some(f) => {
                    f.eval(&[i as f64 / 255.0], &mut out);
                    (out.first().copied().unwrap_or(0.0).clamp(0.0, 1.0) * 255.0 + 0.5) as u8
                }
                None => i as u8,
            })
            .collect();
        if self.doc.charge_functions().is_err() {
            return None;
        }
        let mut rgba = vec![0u8; buf.len()];
        for (o, p) in rgba.as_chunks_mut::<4>().0.iter_mut().zip(buf.as_chunks::<4>().0) {
            // BGRA premultiplicado; con fondo opaco la luminosidad sale de los colores.
            let v = if m.luminosity { (0.3 * p[2] as f32 + 0.59 * p[1] as f32 + 0.11 * p[0] as f32).round().min(255.0) as u8 } else { p[3] };
            o[3] = lut[v as usize];
        }
        Image::from_rgba(mw, mh, &rgba)
    }
}
