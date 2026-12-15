//! Rasterizado de glifos a mascaras de cobertura (antialiasing por area exacta,
//! posicion subpixel horizontal y ajuste de contraste) y cache de mascaras con presupuesto.

use crate::font::Font;
use crate::raster::{FillRule, OutlineRaster, Rasterizer};
use std::collections::HashMap;
use std::sync::{Arc, Mutex};

/// Posiciones subpixel horizontales (cuartos de pixel).
pub const SUBPIXEL_STEPS: u32 = 4;
/// Tamano maximo de glifo en pixeles (por encima se dibuja como path).
pub const MAX_GLYPH_PX: f32 = 512.0;

/// Mascara de cobertura de un glifo.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct GlyphMask {
    /// Desplazamiento del pixel superior izquierdo respecto al origen (linea base), y hacia abajo.
    pub left: i32,
    pub top: i32,
    pub width: u32,
    pub height: u32,
    pub data: Vec<u8>,
}

impl GlyphMask {
    pub fn bytes(&self) -> usize {
        self.data.len() + std::mem::size_of::<GlyphMask>()
    }
}

/// Opciones de rasterizado de texto.
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct GlyphRenderOptions {
    /// Gamma aplicado a la cobertura (1 = lineal). Valores > 1 engrosan el texto.
    pub gamma: f32,
    /// Aumento de contraste 0..1 (oscurece trazos finos sin engordar los gruesos).
    pub contrast: f32,
}

impl Default for GlyphRenderOptions {
    fn default() -> Self {
        GlyphRenderOptions { gamma: 1.2, contrast: 0.3 }
    }
}

impl GlyphRenderOptions {
    /// Tabla de correccion de cobertura.
    pub fn lut(&self) -> [u8; 256] {
        let mut t = [0u8; 256];
        let g = if self.gamma.is_finite() && self.gamma > 0.1 { self.gamma } else { 1.0 };
        let k = self.contrast.clamp(0.0, 1.0);
        for (i, v) in t.iter_mut().enumerate() {
            let c = i as f32 / 255.0;
            let mut y = c.powf(1.0 / g);
            // Curva en S suave centrada en 0.5 que conserva 0 y 1.
            y += k * y * (1.0 - y) * (y - 0.25) * 1.5;
            *v = (y.clamp(0.0, 1.0) * 255.0 + 0.5) as u8;
        }
        t
    }
}

/// Simulaciones de estilo.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct Synthesis {
    pub bold: bool,
    pub italic: bool,
}

/// Rasteriza un glifo a `size` pixeles por em con desplazamiento horizontal `subpixel` (0..1).
pub fn rasterize_glyph(font: &Font, gid: u16, size: f32, subpixel: f32, synth: Synthesis, lut: &[u8; 256], r: &mut Rasterizer) -> Option<GlyphMask> {
    if !(size.is_finite() && size > 0.0 && size <= MAX_GLYPH_PX) {
        return None;
    }
    let bb = font.glyph_bbox(gid)?;
    let s = size / font.units_per_em() as f32;
    let skew = if synth.italic { 0.2 } else { 0.0 };
    let embolden = if synth.bold { (size / 24.0).max(0.5) } else { 0.0 };
    // Caja en pixeles (y hacia abajo).
    let x0 = (bb.x_min * s + skew * bb.y_min.min(0.0) * s + subpixel).floor() - 1.0;
    let x1 = (bb.x_max * s + skew * bb.y_max.max(0.0) * s + subpixel + embolden).ceil() + 1.0;
    let y0 = (-bb.y_max * s).floor() - 1.0;
    let y1 = (-bb.y_min * s).ceil() + 1.0;
    let w = (x1 - x0) as i64;
    let h = (y1 - y0) as i64;
    if w <= 0 || h <= 0 || w > 4096 || h > 4096 {
        return None;
    }
    let (w, h) = (w as usize, h as usize);
    r.reset(w, h);
    let m = [s, 0.0, skew * s, -s, subpixel - x0, -y0];
    {
        let mut sink = OutlineRaster::new(r, m);
        font.outline(gid, &mut sink);
    }
    let mut data = vec![0u8; w * h];
    r.accumulate(FillRule::NonZero, &mut data, w);
    if embolden > 0.0 {
        let e = embolden;
        let whole = e.floor() as usize;
        let frac = e - e.floor();
        for row in data.chunks_mut(w) {
            let src = row.to_vec();
            for x in 0..w {
                let mut v = src[x] as f32;
                for k in 1..=whole {
                    if x >= k {
                        v = v.max(src[x - k] as f32);
                    }
                }
                if x > whole {
                    v = v.max(src[x - whole - 1] as f32 * frac);
                }
                row[x] = v as u8;
            }
        }
    }
    for v in &mut data {
        *v = lut[*v as usize];
    }
    Some(GlyphMask { left: x0 as i32, top: y0 as i32, width: w as u32, height: h as u32, data })
}

#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub struct GlyphKey {
    pub font: u64,
    pub gid: u16,
    /// Tamano en 1/64 px.
    pub size: u32,
    pub subpixel: u8,
    pub synth: Synthesis,
}

impl GlyphKey {
    /// Construye la clave y devuelve tambien el desplazamiento subpixel cuantizado.
    pub fn new(font: &Font, gid: u16, size: f32, x: f32, synth: Synthesis) -> (GlyphKey, f32) {
        let frac = x - x.floor();
        let sp = ((frac * SUBPIXEL_STEPS as f32).round() as u32) % SUBPIXEL_STEPS;
        let size_q = (size * 64.0).round().clamp(0.0, u32::MAX as f32) as u32;
        (GlyphKey { font: font.key(), gid, size: size_q, subpixel: sp as u8, synth }, sp as f32 / SUBPIXEL_STEPS as f32)
    }
}

struct Entry {
    mask: Option<Arc<GlyphMask>>,
    used: u64,
}

struct Inner {
    map: HashMap<GlyphKey, Entry>,
    bytes: usize,
    clock: u64,
}

/// Cache de mascaras compartida entre hilos con presupuesto en bytes.
pub struct GlyphCache {
    inner: Mutex<Inner>,
    budget: usize,
    lut: [u8; 256],
    pub options: GlyphRenderOptions,
}

impl GlyphCache {
    pub fn new(budget_bytes: usize, options: GlyphRenderOptions) -> GlyphCache {
        GlyphCache { inner: Mutex::new(Inner { map: HashMap::new(), bytes: 0, clock: 0 }), budget: budget_bytes, lut: options.lut(), options }
    }

    /// Mascara del glifo (rasterizandolo si falta). `x` es la posicion horizontal en pixeles
    /// para elegir la fase subpixel; devuelve tambien esa fase.
    pub fn get(&self, font: &Font, gid: u16, size: f32, x: f32, synth: Synthesis, r: &mut Rasterizer) -> (Option<Arc<GlyphMask>>, f32) {
        let (key, phase) = GlyphKey::new(font, gid, size, x, synth);
        {
            let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
            g.clock += 1;
            let clock = g.clock;
            if let Some(e) = g.map.get_mut(&key) {
                e.used = clock;
                return (e.mask.clone(), phase);
            }
        }
        // Se rasteriza fuera del candado.
        let m = rasterize_glyph(font, gid, key.size as f32 / 64.0, phase, synth, &self.lut, r).map(Arc::new);
        let mut g = self.inner.lock().unwrap_or_else(|e| e.into_inner());
        let sz = m.as_ref().map(|m| m.bytes()).unwrap_or(0) + 64;
        g.bytes += sz;
        g.clock += 1;
        let clock = g.clock;
        if let Some(old) = g.map.insert(key, Entry { mask: m.clone(), used: clock }) {
            g.bytes -= old.mask.as_ref().map(|m| m.bytes()).unwrap_or(0) + 64;
        }
        if g.bytes > self.budget {
            Self::evict(&mut g, self.budget * 3 / 4);
        }
        (m, phase)
    }

    fn evict(g: &mut Inner, target: usize) {
        let mut v: Vec<(u64, GlyphKey)> = g.map.iter().map(|(k, e)| (e.used, *k)).collect();
        v.sort_unstable_by_key(|x| x.0);
        for (_, k) in v {
            if g.bytes <= target {
                break;
            }
            if let Some(e) = g.map.remove(&k) {
                g.bytes -= e.mask.as_ref().map(|m| m.bytes()).unwrap_or(0) + 64;
            }
        }
    }

    /// Bytes usados (aproximados, incluida la sobrecarga por entrada).
    pub fn bytes(&self) -> usize {
        self.inner.lock().map(|g| g.bytes).unwrap_or(0)
    }
    pub fn len(&self) -> usize {
        self.inner.lock().map(|g| g.map.len()).unwrap_or(0)
    }
    pub fn is_empty(&self) -> bool {
        self.len() == 0
    }
    pub fn clear(&self) {
        if let Ok(mut g) = self.inner.lock() {
            g.map.clear();
            g.bytes = 0;
        }
    }
}
