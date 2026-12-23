//! Display list: ordenes de dibujo y constructor comodo.

use crate::geom::{Color, Point, Rect, Transform};
use crate::path::{Path, Radii, Stroke};
use rsm_text::Font;
use rsm_text::raster::FillRule;
use std::collections::HashMap;
use std::sync::{Arc, OnceLock};

/// Imagen BGRA8 premultiplicada.
#[derive(Debug)]
pub struct Image {
    pub width: u32,
    pub height: u32,
    pub data: Arc<[u8]>,
    pub(crate) mips: OnceLock<Vec<(u32, u32, Vec<u8>)>>,
}

impl Image {
    /// Crea una imagen; devuelve None si las dimensiones no casan con los datos.
    pub fn new(width: u32, height: u32, data: Vec<u8>) -> Option<Arc<Image>> {
        if width == 0 || height == 0 || width > crate::MAX_IMAGE_DIM || height > crate::MAX_IMAGE_DIM {
            return None;
        }
        if (width as usize).checked_mul(height as usize)?.checked_mul(4)? != data.len() {
            return None;
        }
        Some(Arc::new(Image { width, height, data: data.into(), mips: OnceLock::new() }))
    }
    /// Imagen sobre pixeles ya compartidos (sin copiarlos).
    pub fn from_shared(width: u32, height: u32, data: Arc<[u8]>) -> Option<Arc<Image>> {
        if width == 0 || height == 0 || width > crate::MAX_IMAGE_DIM || height > crate::MAX_IMAGE_DIM {
            return None;
        }
        if (width as usize).checked_mul(height as usize)?.checked_mul(4)? != data.len() {
            return None;
        }
        Some(Arc::new(Image { width, height, data, mips: OnceLock::new() }))
    }
    /// Pixeles para reescribirlos (fotogramas de video), si nadie mas usa la imagen.
    pub fn recycle(image: &mut Arc<Image>) -> Option<&mut [u8]> {
        let i = Arc::get_mut(image)?;
        i.mips = OnceLock::new();
        Arc::get_mut(&mut i.data)
    }
    /// Desde RGBA8 no premultiplicado.
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<Arc<Image>> {
        let mut d = Vec::with_capacity(rgba.len());
        for p in rgba.as_chunks::<4>().0.iter() {
            let a = p[3] as u32;
            let m = |c: u8| ((c as u32 * a + 127) / 255) as u8;
            d.extend_from_slice(&[m(p[2]), m(p[1]), m(p[0]), p[3]]);
        }
        Image::new(width, height, d)
    }
    pub fn bytes(&self) -> usize {
        self.data.len() + self.mips.get().map(|m| m.iter().map(|x| x.2.len()).sum()).unwrap_or(0)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum Spread {
    #[default]
    Pad,
    Repeat,
    Reflect,
}

/// Geometria de un gradiente (en el espacio de usuario).
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum GradientKind {
    Linear {
        start: Point,
        end: Point,
    },
    /// Radial de dos circulos (CSS radial = c0 == c1, r0 = 0). La elipse se logra con `transform`.
    Radial {
        c0: Point,
        r0: f32,
        c1: Point,
        r1: f32,
    },
    /// Conico: angulo inicial y final en grados (0 = arriba, sentido horario, como CSS).
    Conic {
        center: Point,
        start_angle: f32,
        end_angle: f32,
    },
}

#[derive(Debug, Clone, PartialEq)]
pub struct Gradient {
    pub kind: GradientKind,
    /// (posicion 0..1, color) ordenadas.
    pub stops: Vec<(f32, Color)>,
    pub spread: Spread,
    /// Transformacion adicional del gradiente (espacio del gradiente -> usuario).
    pub transform: Transform,
}

impl Gradient {
    pub fn linear(start: Point, end: Point, stops: Vec<(f32, Color)>) -> Gradient {
        Gradient { kind: GradientKind::Linear { start, end }, stops, spread: Spread::Pad, transform: Transform::IDENTITY }
    }
    /// Radial CSS: elipse de radios (rx, ry) centrada en `c`.
    pub fn radial(c: Point, rx: f32, ry: f32, stops: Vec<(f32, Color)>) -> Gradient {
        let rx = rx.max(1e-3);
        let t = Transform::translate(c.x, c.y).pre(&Transform::scale(1.0, ry.max(1e-3) / rx));
        Gradient {
            kind: GradientKind::Radial { c0: Point::new(0.0, 0.0), r0: 0.0, c1: Point::new(0.0, 0.0), r1: rx },
            stops,
            spread: Spread::Pad,
            transform: t,
        }
    }
    pub fn conic(center: Point, start_angle: f32, stops: Vec<(f32, Color)>) -> Gradient {
        Gradient {
            kind: GradientKind::Conic { center, start_angle, end_angle: start_angle + 360.0 },
            stops,
            spread: Spread::Repeat,
            transform: Transform::IDENTITY,
        }
    }
    pub fn repeating(mut self) -> Gradient {
        self.spread = Spread::Repeat;
        self
    }
}

/// Pintura de relleno.
#[derive(Debug, Clone, PartialEq)]
pub enum Paint {
    Solid(Color),
    Gradient(Arc<Gradient>),
}

impl From<Color> for Paint {
    fn from(c: Color) -> Paint {
        Paint::Solid(c)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BorderStyle {
    None,
    Hidden,
    Dotted,
    Dashed,
    #[default]
    Solid,
    Double,
    Groove,
    Ridge,
    Inset,
    Outset,
}

/// Lados en orden: arriba, derecha, abajo, izquierda.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BorderSide {
    pub width: f32,
    pub color: Color,
    pub style: BorderStyle,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum ImageQuality {
    /// Vecino mas cercano (image-rendering: pixelated).
    Pixelated,
    /// Bilineal sin mipmaps.
    Low,
    /// Bilineal con mipmaps al reducir.
    #[default]
    High,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub enum BlendMode {
    #[default]
    Normal,
    Multiply,
    Screen,
    Overlay,
    Darken,
    Lighten,
    ColorDodge,
    ColorBurn,
    HardLight,
    SoftLight,
    Difference,
    Exclusion,
    Hue,
    Saturation,
    Color,
    Luminosity,
    PlusLighter,
    /// Conserva del fondo lo que cubre la capa: asi se aplican las mascaras.
    DestinationIn,
    /// La capa donde no hay fondo, y nada mas.
    SourceOut,
    /// Lo que solo cubre uno de los dos.
    Xor,
}

impl BlendMode {
    pub const ALL: [BlendMode; 20] = [
        BlendMode::Normal,
        BlendMode::Multiply,
        BlendMode::Screen,
        BlendMode::Overlay,
        BlendMode::Darken,
        BlendMode::Lighten,
        BlendMode::ColorDodge,
        BlendMode::ColorBurn,
        BlendMode::HardLight,
        BlendMode::SoftLight,
        BlendMode::Difference,
        BlendMode::Exclusion,
        BlendMode::Hue,
        BlendMode::Saturation,
        BlendMode::Color,
        BlendMode::Luminosity,
        BlendMode::PlusLighter,
        BlendMode::DestinationIn,
        BlendMode::SourceOut,
        BlendMode::Xor,
    ];
}

/// Filtros CSS aplicados a una capa.
#[derive(Debug, Clone, Copy, PartialEq)]
pub enum Filter {
    /// Desviacion tipica en pixeles.
    Blur(f32),
    DropShadow {
        offset: Point,
        blur: f32,
        color: Color,
    },
    Brightness(f32),
    Contrast(f32),
    Grayscale(f32),
    HueRotate(f32),
    Invert(f32),
    Opacity(f32),
    Saturate(f32),
    Sepia(f32),
    /// Para las mascaras de luminancia: el alfa pasa a ser la luminancia del color, ya
    /// multiplicada por el alfa que habia.
    LuminanceToAlpha,
}

/// Glifo colocado (posicion de su origen en la linea base).
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct GlyphInstance {
    pub id: u16,
    pub x: f32,
    pub y: f32,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct FontId(pub u32);
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub struct ImageId(pub u32);

/// Una orden de la display list.
#[derive(Debug, Clone, PartialEq)]
pub enum Item {
    Rect {
        rect: Rect,
        paint: Paint,
    },
    RoundedRect {
        rect: Rect,
        radii: Radii,
        paint: Paint,
    },
    Border {
        rect: Rect,
        radii: Radii,
        sides: [BorderSide; 4],
    },
    FillPath {
        path: Arc<Path>,
        rule: FillRule,
        paint: Paint,
    },
    StrokePath {
        path: Arc<Path>,
        stroke: Arc<Stroke>,
        paint: Paint,
    },
    Image {
        image: ImageId,
        dest: Rect,
        src: Rect,
        quality: ImageQuality,
    },
    Glyphs {
        font: FontId,
        size: f32,
        color: Color,
        bold: bool,
        italic: bool,
        glyphs: Arc<[GlyphInstance]>,
    },
    BoxShadow {
        rect: Rect,
        radii: Radii,
        offset: Point,
        blur: f32,
        spread: f32,
        color: Color,
        inset: bool,
    },
    PushClipRect(Rect),
    PushClipRoundedRect(Rect, Radii),
    PushClipPath(Arc<Path>, FillRule),
    PopClip,
    PushTransform(Transform),
    PopTransform,
    PushLayer {
        opacity: f32,
        blend: BlendMode,
        filters: Vec<Filter>,
    },
    PopLayer,
    /// Una capa a la que se aplica un grafo de filtro de SVG; se cierra con `PopLayer`.
    PushFilter(Arc<crate::filter::Graph>),
    /// `backdrop-filter`: lo ya pintado bajo esa zona se sustituye por su version filtrada.
    Backdrop {
        rect: Rect,
        radii: Radii,
        filters: Vec<Filter>,
    },
}

impl Item {
    /// Zona que puede tocar, en sus propias coordenadas; `None` si solo abre o cierra grupos.
    pub fn bounds(&self) -> Option<Rect> {
        Some(match self {
            Item::Rect { rect, .. } | Item::RoundedRect { rect, .. } | Item::Border { rect, .. } => *rect,
            Item::FillPath { path, .. } => path.bounds(),
            Item::StrokePath { path, stroke, .. } => {
                let e = stroke.width * stroke.miter_limit.max(1.0);
                path.bounds().inflate(e, e)
            }
            Item::Image { dest, .. } => *dest,
            Item::Backdrop { rect, .. } => *rect,
            Item::Glyphs { size, glyphs, .. } => {
                let of = |g: &GlyphInstance| Rect::new(g.x, g.y, 0.0, 0.0).inflate(*size * 2.0, *size * 2.0);
                let first = of(glyphs.first()?);
                glyphs.iter().fold(first, |a, g| a.union(&of(g)))
            }
            Item::BoxShadow { rect, offset, blur, spread, .. } => {
                let e = blur * 1.5 + spread.max(0.0) + 1.0;
                rect.union(&rect.translate(offset.x, offset.y)).inflate(e, e)
            }
            _ => return None,
        })
    }
}

/// Lista de dibujo con sus recursos.
#[derive(Debug, Clone, Default)]
pub struct DisplayList {
    pub items: Vec<Item>,
    pub fonts: Vec<Font>,
    pub images: Vec<Arc<Image>>,
    /// Color de fondo con el que se limpia cada zona antes de pintar.
    pub background: Color,
}

impl DisplayList {
    pub fn new() -> DisplayList {
        DisplayList::default()
    }
    /// Memoria aproximada (sin contar fuentes compartidas).
    pub fn bytes(&self) -> usize {
        let mut n = self.items.capacity() * std::mem::size_of::<Item>();
        for it in &self.items {
            n += match it {
                Item::Glyphs { glyphs, .. } => glyphs.len() * std::mem::size_of::<GlyphInstance>(),
                Item::FillPath { path, .. } | Item::StrokePath { path, .. } | Item::PushClipPath(path, _) => path.points.len() * 8 + path.verbs.len(),
                _ => 0,
            };
        }
        n + self.images.iter().map(|i| i.bytes()).sum::<usize>()
    }
}

/// Constructor con pilas comprobadas.
#[derive(Default)]
pub struct Builder {
    list: DisplayList,
    /// Pila combinada: 0 recorte, 1 transformacion, 2 capa.
    stack: Vec<u8>,
    /// Indice de cada imagen registrada, por la direccion de su `Arc` (la lista guarda una copia, asi que la
    /// direccion no se reutiliza mientras dure el constructor).
    image_ids: HashMap<usize, u32>,
    /// Indice de cada fuente registrada, por su clave (una por instancia de variacion).
    font_ids: HashMap<u64, u32>,
    /// Fuentes ya registradas examinadas al buscar (para medir el trabajo en las pruebas).
    #[cfg(test)]
    font_probes: usize,
    /// Imagenes ya registradas examinadas al buscar (para medir el trabajo en las pruebas).
    #[cfg(test)]
    image_probes: usize,
}

impl Builder {
    pub fn new() -> Builder {
        Builder::default()
    }
    pub fn with_background(mut self, c: Color) -> Builder {
        self.list.background = c;
        self
    }
    /// Registra una fuente (sin repetir por clave). Coste constante: muchos pesos variables
    /// distintos en una pagina no pueden volverse cuadraticos.
    pub fn font(&mut self, f: &Font) -> FontId {
        #[cfg(test)]
        {
            self.font_probes += 1;
        }
        let next = self.list.fonts.len() as u32;
        let id = *self.font_ids.entry(f.key()).or_insert(next);
        if id == next {
            self.list.fonts.push(f.clone());
        }
        FontId(id)
    }
    /// Registra una imagen (sin repetir el mismo `Arc`). Coste constante: una pagina con cientos de miles de
    /// imagenes no puede volverse cuadratica.
    pub fn image(&mut self, img: &Arc<Image>) -> ImageId {
        #[cfg(test)]
        {
            self.image_probes += 1;
        }
        let next = self.list.images.len() as u32;
        let id = *self.image_ids.entry(Arc::as_ptr(img) as usize).or_insert(next);
        if id == next {
            self.list.images.push(img.clone());
        }
        ImageId(id)
    }
    /// Elementos grabados hasta ahora.
    pub fn len(&self) -> usize {
        self.list.items.len()
    }
    pub fn is_empty(&self) -> bool {
        self.list.items.is_empty()
    }
    pub fn push(&mut self, item: Item) -> &mut Self {
        self.list.items.push(item);
        self
    }
    pub fn rect(&mut self, rect: Rect, paint: impl Into<Paint>) -> &mut Self {
        self.push(Item::Rect { rect, paint: paint.into() })
    }
    pub fn rounded_rect(&mut self, rect: Rect, radii: Radii, paint: impl Into<Paint>) -> &mut Self {
        if radii.is_zero() {
            return self.rect(rect, paint);
        }
        self.push(Item::RoundedRect { rect, radii, paint: paint.into() })
    }
    pub fn gradient_rect(&mut self, rect: Rect, g: Gradient) -> &mut Self {
        self.push(Item::Rect { rect, paint: Paint::Gradient(Arc::new(g)) })
    }
    pub fn border(&mut self, rect: Rect, radii: Radii, sides: [BorderSide; 4]) -> &mut Self {
        self.push(Item::Border { rect, radii, sides })
    }
    /// Borde uniforme.
    pub fn border_uniform(&mut self, rect: Rect, radii: Radii, width: f32, color: Color, style: BorderStyle) -> &mut Self {
        let s = BorderSide { width, color, style };
        self.border(rect, radii, [s; 4])
    }
    pub fn fill_path(&mut self, path: Path, rule: FillRule, paint: impl Into<Paint>) -> &mut Self {
        self.push(Item::FillPath { path: Arc::new(path), rule, paint: paint.into() })
    }
    pub fn stroke_path(&mut self, path: Path, stroke: Stroke, paint: impl Into<Paint>) -> &mut Self {
        self.push(Item::StrokePath { path: Arc::new(path), stroke: Arc::new(stroke), paint: paint.into() })
    }
    pub fn line(&mut self, a: Point, b: Point, width: f32, color: Color) -> &mut Self {
        let mut p = Path::new();
        p.move_to(a.x, a.y).line_to(b.x, b.y);
        self.stroke_path(p, Stroke { width, ..Default::default() }, color)
    }
    pub fn draw_image(&mut self, img: &Arc<Image>, dest: Rect, quality: ImageQuality) -> &mut Self {
        let id = self.image(img);
        let src = Rect::new(0.0, 0.0, img.width as f32, img.height as f32);
        self.push(Item::Image { image: id, dest, src, quality })
    }
    pub fn draw_image_part(&mut self, img: &Arc<Image>, src: Rect, dest: Rect, quality: ImageQuality) -> &mut Self {
        let id = self.image(img);
        self.push(Item::Image { image: id, dest, src, quality })
    }
    pub fn glyphs(&mut self, font: &Font, size: f32, color: Color, glyphs: Vec<GlyphInstance>) -> &mut Self {
        let f = self.font(font);
        self.push(Item::Glyphs { font: f, size, color, bold: false, italic: false, glyphs: glyphs.into() })
    }
    /// Dibuja un tramo con forma de rsm-text con origen en la linea base.
    pub fn shaped_run(&mut self, run: &rsm_text::ShapedRun, origin: Point, color: Color) -> &mut Self {
        let mut x = origin.x;
        let mut y = origin.y;
        let mut v = Vec::with_capacity(run.glyphs.len());
        for g in &run.glyphs {
            v.push(GlyphInstance { id: g.id, x: x + g.x_offset, y: y + g.y_offset });
            x += g.x_advance;
            y += g.y_advance;
        }
        let f = self.font(&run.font);
        self.push(Item::Glyphs { font: f, size: run.size, color, bold: run.synthesis.bold, italic: run.synthesis.italic, glyphs: v.into() })
    }
    #[allow(clippy::too_many_arguments)]
    pub fn box_shadow(&mut self, rect: Rect, radii: Radii, offset: Point, blur: f32, spread: f32, color: Color, inset: bool) -> &mut Self {
        self.push(Item::BoxShadow { rect, radii, offset, blur, spread, color, inset })
    }
    fn open(&mut self, kind: u8, item: Item) -> &mut Self {
        self.stack.push(kind);
        self.push(item)
    }
    /// Cierra hasta el ultimo elemento de tipo `kind` (cerrando los internos).
    fn close(&mut self, kind: u8) -> &mut Self {
        if !self.stack.contains(&kind) {
            return self;
        }
        while let Some(k) = self.stack.pop() {
            let it = match k {
                0 => Item::PopClip,
                1 => Item::PopTransform,
                _ => Item::PopLayer,
            };
            self.list.items.push(it);
            if k == kind {
                break;
            }
        }
        self
    }
    pub fn push_clip_rect(&mut self, r: Rect) -> &mut Self {
        self.open(0, Item::PushClipRect(r))
    }
    pub fn push_clip_rounded_rect(&mut self, r: Rect, radii: Radii) -> &mut Self {
        self.open(0, Item::PushClipRoundedRect(r, radii))
    }
    pub fn push_clip_path(&mut self, p: Path, rule: FillRule) -> &mut Self {
        self.open(0, Item::PushClipPath(Arc::new(p), rule))
    }
    pub fn pop_clip(&mut self) -> &mut Self {
        self.close(0)
    }
    pub fn push_transform(&mut self, t: Transform) -> &mut Self {
        self.open(1, Item::PushTransform(t))
    }
    pub fn pop_transform(&mut self) -> &mut Self {
        self.close(1)
    }
    pub fn push_layer(&mut self, opacity: f32, blend: BlendMode, filters: Vec<Filter>) -> &mut Self {
        self.open(2, Item::PushLayer { opacity, blend, filters })
    }
    pub fn push_filter(&mut self, graph: Arc<crate::filter::Graph>) -> &mut Self {
        self.open(2, Item::PushFilter(graph))
    }
    pub fn push_opacity(&mut self, opacity: f32) -> &mut Self {
        self.push_layer(opacity, BlendMode::Normal, Vec::new())
    }
    pub fn pop_layer(&mut self) -> &mut Self {
        self.close(2)
    }
    /// Posicion actual, para repetir despues lo que se dibuje desde ella.
    pub fn mark(&self) -> usize {
        self.list.items.len()
    }
    /// Repite las ordenes entre dos marcas, que han de tener sus pilas equilibradas.
    pub fn replay(&mut self, from: usize, to: usize) {
        if from <= to && to <= self.list.items.len() {
            self.list.items.extend_from_within(from..to);
        }
    }
    /// Cierra lo que quede abierto y devuelve la lista.
    pub fn finish(mut self) -> DisplayList {
        while let Some(&k) = self.stack.last() {
            self.close(k);
        }
        self.list
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn image_registration_work_is_linear() {
        let imgs: Vec<_> = (0..2000).map(|_| Image::new(1, 1, vec![0; 4]).unwrap()).collect();
        let mut b = Builder::new();
        for (i, img) in imgs.iter().enumerate() {
            assert_eq!(b.image(img), ImageId(i as u32));
        }
        // La misma imagen otra vez devuelve su indice sin crecer la lista.
        for (i, img) in imgs.iter().enumerate().rev() {
            assert_eq!(b.image(img), ImageId(i as u32));
        }
        assert_eq!(b.list.images.len(), 2000);
        // Una busqueda lineal examinaria unos 4 millones de imagenes; aqui, una por llamada.
        assert!(b.image_probes <= 2 * 4000, "{} imagenes examinadas", b.image_probes);
    }

    /// Fuente minima (solo `head` y `maxp`).
    fn tiny_font() -> Font {
        let mut head = vec![0u8; 54];
        head[18..20].copy_from_slice(&1000u16.to_be_bytes());
        let mut maxp = vec![0u8; 6];
        maxp[4..6].copy_from_slice(&1u16.to_be_bytes());
        let mut f = vec![0, 1, 0, 0, 0, 2, 0, 32, 0, 1, 0, 0];
        let mut off = 12 + 2 * 16;
        for (tag, t) in [(b"head", &head), (b"maxp", &maxp)] {
            f.extend_from_slice(tag);
            f.extend_from_slice(&[0; 4]);
            f.extend_from_slice(&(off as u32).to_be_bytes());
            f.extend_from_slice(&(t.len() as u32).to_be_bytes());
            off += t.len().next_multiple_of(4);
        }
        for t in [&head, &maxp] {
            f.extend_from_slice(t);
            f.resize(f.len().next_multiple_of(4), 0);
        }
        Font::from_bytes(f, 0).unwrap()
    }

    #[test]
    fn font_registration_work_is_linear() {
        // Una instancia por peso variable distinto: claves distintas.
        let base = tiny_font();
        let fonts: Vec<_> = (0..2000u64).map(|i| base.clone().with_key(1000 + i)).collect();
        let mut b = Builder::new();
        for (i, f) in fonts.iter().enumerate() {
            assert_eq!(b.font(f), FontId(i as u32));
        }
        for (i, f) in fonts.iter().enumerate().rev() {
            assert_eq!(b.font(f), FontId(i as u32));
        }
        assert_eq!(b.list.fonts.len(), 2000);
        // Una busqueda lineal examinaria unos 4 millones de fuentes; aqui, una por llamada.
        assert!(b.font_probes <= 2 * 4000, "{} fuentes examinadas", b.font_probes);
    }
}
