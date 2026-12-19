//! Lo que el contexto 2D de `canvas` pide al integrador: un lienzo que rasteriza ordenes ya
//! resueltas (trazados en pixeles del lienzo, pinturas, estado) y devuelve pixeles. Todo es
//! `Send`: un lienzo puede vivir en un worker (`OffscreenCanvas`).

use std::sync::Arc;

/// Mapa de bits BGRA8 premultiplicado, compartido sin copiar.
#[derive(Clone, Debug)]
pub struct Bitmap {
    pub width: u32,
    pub height: u32,
    pub data: Arc<[u8]>,
}

impl Bitmap {
    /// `None` si los datos no casan con las dimensiones.
    pub fn new(width: u32, height: u32, data: Arc<[u8]>) -> Option<Bitmap> {
        let need = (width as usize).checked_mul(height as usize)?.checked_mul(4)?;
        (width > 0 && height > 0 && data.len() == need).then_some(Bitmap { width, height, data })
    }
    /// Desde RGBA8 sin premultiplicar.
    pub fn from_rgba(width: u32, height: u32, rgba: &[u8]) -> Option<Bitmap> {
        let mut d = Vec::with_capacity(rgba.len());
        for p in rgba.as_chunks::<4>().0 {
            let a = p[3] as u32;
            let m = |c: u8| ((c as u32 * a + 127) / 255) as u8;
            d.extend_from_slice(&[m(p[2]), m(p[1]), m(p[0]), p[3]]);
        }
        Bitmap::new(width, height, d.into())
    }
    /// RGBA8 sin premultiplicar de un rectangulo (lo de fuera, transparente).
    pub fn read_rgba(&self, x: i32, y: i32, w: u32, h: u32) -> Vec<u8> {
        let mut out = vec![0u8; w as usize * h as usize * 4];
        for row in 0..h as i64 {
            let sy = y as i64 + row;
            if sy < 0 || sy >= self.height as i64 {
                continue;
            }
            for col in 0..w as i64 {
                let sx = x as i64 + col;
                if sx < 0 || sx >= self.width as i64 {
                    continue;
                }
                let s = ((sy as usize * self.width as usize) + sx as usize) * 4;
                let d = ((row as usize * w as usize) + col as usize) * 4;
                let p = &self.data[s..s + 4];
                let a = p[3] as u32;
                let un = |c: u8| (c as u32 * 255 + a / 2).checked_div(a).map_or(0, |v| v.min(255) as u8);
                out[d..d + 4].copy_from_slice(&[un(p[2]), un(p[1]), un(p[0]), p[3]]);
            }
        }
        out
    }
}

/// Imagen de un elemento para el lienzo y de donde vino, para decidir si lo contamina.
#[derive(Clone, Debug)]
pub struct ImageSource {
    pub bitmap: Bitmap,
    /// La pagina puede leer sus pixeles: la respuesta no fue opaca (propio origen tras todas
    /// las redirecciones, `data:` o CORS superado). Lo decide quien la descargo, con el modo
    /// con que se pidio, no con el atributo `crossorigin` de ahora.
    pub clean: bool,
}

/// Orden de un trazado.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum PathVerb {
    Move,
    Line,
    Quad,
    Cubic,
    Close,
}

/// Trazado en pixeles del lienzo (ya transformado).
#[derive(Clone, Debug, Default, PartialEq)]
pub struct CanvasPath {
    pub verbs: Vec<PathVerb>,
    pub points: Vec<[f32; 2]>,
}

/// Matriz afin `[a, b, c, d, e, f]` (x' = a x + c y + e; y' = b x + d y + f).
pub type Matrix = [f64; 6];

/// Geometria de un gradiente, en el espacio de usuario del momento de pintar.
#[derive(Clone, Debug, PartialEq)]
pub enum GradientShape {
    Linear {
        x0: f32,
        y0: f32,
        x1: f32,
        y1: f32,
    },
    Radial {
        x0: f32,
        y0: f32,
        r0: f32,
        x1: f32,
        y1: f32,
        r1: f32,
    },
    /// Angulo inicial en radianes desde el eje x, sentido horario.
    Conic {
        angle: f32,
        x: f32,
        y: f32,
    },
}

#[derive(Clone, Debug, PartialEq)]
pub struct GradientSpec {
    pub shape: GradientShape,
    /// (posicion, RGBA sin premultiplicar), ordenadas.
    pub stops: Vec<(f32, [u8; 4])>,
}

#[derive(Clone, Debug)]
pub struct PatternSpec {
    pub image: Bitmap,
    pub repeat_x: bool,
    pub repeat_y: bool,
    /// `setTransform` del patron (espacio del patron -> usuario).
    pub transform: Matrix,
}

/// Pintura de relleno o trazo.
#[derive(Clone, Debug)]
pub enum CanvasPaint {
    /// RGBA sin premultiplicar.
    Color([u8; 4]),
    Gradient(Arc<GradientSpec>),
    Pattern(Arc<PatternSpec>),
}

/// `globalCompositeOperation`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum CompositeOp {
    #[default]
    SourceOver,
    SourceIn,
    SourceOut,
    SourceAtop,
    DestinationOver,
    DestinationIn,
    DestinationOut,
    DestinationAtop,
    Lighter,
    Copy,
    Xor,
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
}

impl CompositeOp {
    pub const NAMES: [(&'static str, CompositeOp); 26] = [
        ("source-over", CompositeOp::SourceOver),
        ("source-in", CompositeOp::SourceIn),
        ("source-out", CompositeOp::SourceOut),
        ("source-atop", CompositeOp::SourceAtop),
        ("destination-over", CompositeOp::DestinationOver),
        ("destination-in", CompositeOp::DestinationIn),
        ("destination-out", CompositeOp::DestinationOut),
        ("destination-atop", CompositeOp::DestinationAtop),
        ("lighter", CompositeOp::Lighter),
        ("copy", CompositeOp::Copy),
        ("xor", CompositeOp::Xor),
        ("multiply", CompositeOp::Multiply),
        ("screen", CompositeOp::Screen),
        ("overlay", CompositeOp::Overlay),
        ("darken", CompositeOp::Darken),
        ("lighten", CompositeOp::Lighten),
        ("color-dodge", CompositeOp::ColorDodge),
        ("color-burn", CompositeOp::ColorBurn),
        ("hard-light", CompositeOp::HardLight),
        ("soft-light", CompositeOp::SoftLight),
        ("difference", CompositeOp::Difference),
        ("exclusion", CompositeOp::Exclusion),
        ("hue", CompositeOp::Hue),
        ("saturation", CompositeOp::Saturation),
        ("color", CompositeOp::Color),
        ("luminosity", CompositeOp::Luminosity),
    ];
}

/// Funcion de `ctx.filter`.
#[derive(Clone, Copy, Debug, PartialEq)]
pub enum CanvasFilter {
    /// Desviacion tipica en pixeles del lienzo.
    Blur(f32),
    Brightness(f32),
    Contrast(f32),
    Grayscale(f32),
    /// Grados.
    HueRotate(f32),
    Invert(f32),
    Opacity(f32),
    Saturate(f32),
    Sepia(f32),
    DropShadow {
        dx: f32,
        dy: f32,
        blur: f32,
        color: [u8; 4],
    },
}

/// Sombra visible (`shadowColor` no transparente y desplazamiento o desenfoque).
#[derive(Clone, Copy, Debug, PartialEq)]
pub struct Shadow {
    pub color: [u8; 4],
    /// `shadowBlur` (la desviacion tipica es la mitad).
    pub blur: f32,
    pub dx: f32,
    pub dy: f32,
}

/// Parametros de trazo en el espacio de usuario.
#[derive(Clone, Debug, PartialEq)]
pub struct StrokeStyle {
    pub width: f32,
    /// 0 `butt`, 1 `round`, 2 `square`.
    pub cap: u8,
    /// 0 `miter`, 1 `round`, 2 `bevel`.
    pub join: u8,
    pub miter_limit: f32,
    pub dashes: Vec<f32>,
    pub dash_offset: f32,
}

/// Fuente ya interpretada de `ctx.font`.
#[derive(Clone, Debug, PartialEq)]
pub struct FontSpec {
    pub families: Vec<String>,
    /// px.
    pub size: f32,
    pub weight: f32,
    pub italic: bool,
    /// Porcentaje.
    pub stretch: f32,
    pub small_caps: bool,
    pub letter_spacing: f32,
    pub word_spacing: f32,
    /// Idioma de `lang` del lienzo, para el shaping.
    pub lang: Option<String>,
}

/// Todo lo que afecta a una orden de dibujo.
#[derive(Clone, Debug)]
pub struct DrawState {
    pub transform: Matrix,
    pub alpha: f32,
    pub op: CompositeOp,
    pub shadow: Option<Shadow>,
    pub filters: Vec<CanvasFilter>,
    pub smoothing: bool,
    /// 0 `low`, 1 `medium`, 2 `high`.
    pub quality: u8,
    /// Recortes acumulados (interseccion): trazado en pixeles del lienzo y si es `evenodd`.
    pub clip: Option<Arc<Vec<(CanvasPath, bool)>>>,
}

/// `textAlign` ya resuelto contra la direccion.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum TextAnchor {
    Left,
    Center,
    Right,
}

/// `textBaseline`.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Default)]
pub enum TextBaseline {
    Top,
    Hanging,
    Middle,
    #[default]
    Alphabetic,
    Ideographic,
    Bottom,
}

/// Una orden de dibujo.
pub enum DrawOp<'a> {
    Fill {
        path: &'a CanvasPath,
        even_odd: bool,
        paint: &'a CanvasPaint,
    },
    Stroke {
        path: &'a CanvasPath,
        style: &'a StrokeStyle,
        paint: &'a CanvasPaint,
    },
    /// `src` en pixeles de la imagen y `dst` en el espacio de usuario: (x, y, ancho, alto).
    Image {
        image: &'a Bitmap,
        src: [f32; 4],
        dst: [f32; 4],
    },
    Text {
        text: &'a str,
        font: &'a FontSpec,
        x: f32,
        y: f32,
        max_width: Option<f32>,
        anchor: TextAnchor,
        baseline: TextBaseline,
        rtl: bool,
        paint: &'a CanvasPaint,
        stroke: Option<&'a StrokeStyle>,
    },
    /// `clearRect`: el trazado (en pixeles del lienzo) queda transparente dentro del recorte.
    Clear {
        path: &'a CanvasPath,
    },
}

/// Resultado de `measureText` en px.
#[derive(Clone, Copy, Debug, Default, PartialEq)]
pub struct TextMeasure {
    pub width: f32,
    pub actual_left: f32,
    pub actual_right: f32,
    pub actual_ascent: f32,
    pub actual_descent: f32,
    pub font_ascent: f32,
    pub font_descent: f32,
    pub em_ascent: f32,
    pub em_descent: f32,
    pub hanging: f32,
    pub alphabetic: f32,
    pub ideographic: f32,
}

/// Un lienzo del integrador. Los pixeles nunca salen sin pasar por este crate, que decide el
/// origen (contaminacion) y la defensa contra la huella digital.
pub trait CanvasBackend: Send {
    /// Cambia el tamano (y borra). Falso si no hay memoria para ese tamano.
    fn resize(&mut self, width: u32, height: u32) -> bool;
    fn draw(&mut self, state: &DrawState, op: DrawOp<'_>);
    /// RGBA8 sin premultiplicar de un rectangulo (lo de fuera, transparente).
    fn read(&self, x: i32, y: i32, w: u32, h: u32) -> Vec<u8>;
    /// `putImageData`: escribe RGBA8 sin premultiplicar tal cual, sin componer.
    fn write(&mut self, x: i32, y: i32, w: u32, h: u32, rgba: &[u8]);
    /// Contenido actual, compartido sin copiar mientras no se vuelva a dibujar.
    fn snapshot(&self) -> Option<Bitmap>;
    fn measure_text(&mut self, text: &str, font: &FontSpec) -> TextMeasure;
    /// Codifica RGBA8 sin premultiplicar. Devuelve (tipo, bytes); un tipo no soportado
    /// cae en PNG, como pide el estandar.
    fn encode(&self, rgba: &[u8], width: u32, height: u32, mime: &str, quality: Option<f64>) -> Option<(String, Vec<u8>)>;
    /// `isPointInPath` (sin `stroke`) e `isPointInStroke`: el punto y el trazado en pixeles
    /// del lienzo; `transform` es la del trazo.
    fn hit(&mut self, path: &CanvasPath, even_odd: bool, stroke: Option<(&StrokeStyle, &Matrix)>, x: f32, y: f32) -> bool;
}
