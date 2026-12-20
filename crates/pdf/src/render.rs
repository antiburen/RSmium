//! Pintura de paginas (ISO 32000-1, 8 a 11): interpreta el contenido y graba una display list de
//! `rsm-gfx` en pixeles de dispositivo, con la pagina arriba a la izquierda.
//!
//! Lo que cubre la v1 esta en `docs/estado/pdf.md`. Todo esta acotado: operadores por pagina,
//! pila `q`/`Q`, Form XObjects anidados, elementos de la display list, recortes abiertos (por debajo
//! de la pila de `rsm-gfx`), teselas de patron, mascaras suaves y el trabajo de la pagina. Al pasarse
//! de un limite la pagina se queda con lo pintado hasta ahi y lo dice en [`Rendered::error`].

use crate::Error;
use crate::color::ColorSpace;
use crate::content::{Content, Op};
use crate::document::{Document, Page};
use crate::font::{FontSource, PdfFont};
use crate::image::{self, Raster};
use crate::object::{Dict, Object, Ref};
use crate::shading::{self, Shade, Shading, color};
use rsm_gfx::{BlendMode, Builder, Color, DisplayList, Gradient, Image, ImageQuality, Item, LineCap, LineJoin, Paint, Path, Point, Rect, Stroke, Transform};
use rsm_text::raster::FillRule;
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;

/// Escala maxima (pixeles por punto) que se acepta al pintar.
pub const MAX_SCALE: f64 = 64.0;
/// Lado maximo de la pagina pintada, en pixeles.
pub const MAX_PAGE_SIDE: u32 = 32768;
/// Elementos de la display list de una pagina (por debajo de lo que acepta su codec, y de lo
/// que cabe en `max_page_bytes` a [`LIST_ITEM_BYTES`] cada uno).
pub const MAX_ITEMS: usize = 1 << 20;
/// Recortes y capas abiertos a la vez (la pila de `rsm-gfx` es de 256).
pub const MAX_OPEN: usize = 200;
/// Segmentos de un trazado.
pub const MAX_PATH_SEGMENTS: usize = 1 << 20;
/// Teselas que se pintan de un patron en un relleno.
pub const MAX_TILES: usize = 16384;
/// Mascaras suaves por pagina (cada una se rasteriza aparte).
pub const MAX_SOFT_MASKS: usize = 32;
/// Pixeles de la imagen de una mascara suave.
pub const MAX_MASK_PIXELS: u64 = 1 << 22;
/// Pasos de trabajo de una pagina (tokens, objetos y pixeles cobrados).
pub const PAGE_STEPS: u64 = 200_000_000;
/// Anotaciones que se pintan por pagina.
pub const MAX_ANNOTS: usize = 4096;
/// Pixeles por paso en el coste estimado de rasterizar lo que se graba (rellenos, trazos,
/// imagenes, teselas y mascaras): una pagina que tardaria demasiado en pintarse se corta antes.
pub const AREA_PER_STEP: f64 = 4.0;
/// Pasos que cuesta cada `Do` (busca el objeto y su stream aunque no pinte nada).
pub const DO_STEPS: u64 = 256;
/// Pasos que cuesta cargar una fuente, mas uno por cada 16 bytes de su programa.
pub const FONT_STEPS: u64 = 4096;
/// Bytes de contenido de formularios que se guardan decodificados por pagina (un formulario
/// pintado muchas veces no se descomprime cada vez).
pub const MAX_FORM_CACHE: usize = 32 << 20;
/// Tramos de discontinuo que `rsm-gfx` genera como mucho por trazo.
const DASH_SEGMENTS: usize = 1 << 18;
/// Fuentes directas (diccionario en `/Font`, sin referencia) que se recuerdan por pagina.
pub const MAX_DIRECT_FONTS: usize = 64;
/// Veces el area de su recorte que cuesta una capa de opacidad o mezcla (crearla vacia y
/// componerla), en pixeles que valen como los de un relleno.
pub const LAYER_WEIGHT: f64 = 2.0;
/// Memoria que se cobra por elemento de la lista de pintura, sin los puntos de su trazado
/// (medida): el elemento en una lista que crece al doble, su trazado compartido (`Arc<Path>`) y
/// sus verbos, con la cabecera del asignador de cada bloque.
pub const LIST_ITEM_BYTES: usize = 2 * std::mem::size_of::<Item>() + 16 + std::mem::size_of::<Path>() + 8 + 3 * crate::shading::ALLOC_HEADER;

/// Matriz de PDF `[a b c d e f]`.
type M = [f64; 6];
const IDENTITY: M = [1.0, 0.0, 0.0, 1.0, 0.0, 0.0];

fn concat(a: &M, b: &M) -> M {
    shading::concat(a, b)
}

fn apply(m: &M, x: f64, y: f64) -> (f64, f64) {
    (m[0] * x + m[2] * y + m[4], m[1] * x + m[3] * y + m[5])
}

fn to_t(m: &M) -> Transform {
    Transform::new(m[0] as f32, m[1] as f32, m[2] as f32, m[3] as f32, m[4] as f32, m[5] as f32)
}

fn invert(m: &M) -> Option<M> {
    let det = m[0] * m[3] - m[1] * m[2];
    if det.abs() < 1e-300 || !det.is_finite() {
        return None;
    }
    let (a, b, c, d) = (m[3] / det, -m[1] / det, -m[2] / det, m[0] / det);
    Some([a, b, c, d, -(m[4] * a + m[5] * c), -(m[4] * b + m[5] * d)])
}

fn finite(m: &M) -> bool {
    m.iter().all(|v| v.is_finite() && v.abs() < 1e12)
}

/// Escala media de una matriz (raiz del determinante).
fn scale_of(m: &M) -> f64 {
    (m[0] * m[3] - m[1] * m[2]).abs().sqrt()
}

/// Pagina pintada.
pub struct Rendered {
    pub list: DisplayList,
    pub width: u32,
    pub height: u32,
    /// Limite o error que corto la pagina antes de acabar.
    pub error: Option<Error>,
    /// Cosas que no se pudieron pintar (operadores con errores, imagenes sin codec...).
    pub skipped: u32,
    /// Trabajo de la pintura: pasos y bytes cobrados al presupuesto de la pagina.
    pub work: (u64, u64),
}

#[derive(Clone)]
struct PaintColor {
    cs: Rc<ColorSpace>,
    comps: Vec<f64>,
    /// Patron (`/Pattern` y su nombre) si el espacio es Pattern.
    pattern: Option<Object>,
}

impl PaintColor {
    fn gray0() -> PaintColor {
        PaintColor { cs: Rc::new(ColorSpace::Gray), comps: vec![0.0], pattern: None }
    }
    fn rgb(&self) -> [f32; 3] {
        match self.cs.as_ref() {
            ColorSpace::Pattern(Some(under)) => under.to_rgb(&self.comps),
            cs => cs.to_rgb(&self.comps),
        }
    }
}

#[derive(Clone)]
struct SoftMask {
    group: Object,
    luminosity: bool,
    backdrop: Option<[f32; 3]>,
    transfer: Option<Object>,
    ctm: M,
}

#[derive(Clone)]
struct GState {
    ctm: M,
    fill: PaintColor,
    stroke: PaintColor,
    line_width: f64,
    cap: LineCap,
    join: LineJoin,
    miter: f64,
    dash: (Vec<f64>, f64),
    fill_alpha: f64,
    stroke_alpha: f64,
    blend: BlendMode,
    smask: Option<Rc<SoftMask>>,
    font: Option<Rc<PdfFont>>,
    font_size: f64,
    char_spacing: f64,
    word_spacing: f64,
    hscale: f64,
    leading: f64,
    rise: f64,
    render_mode: i64,
    /// Caja en el dispositivo del recorte actual: una capa se rasteriza en toda ella.
    clip: Rect,
}

impl GState {
    fn new(ctm: M) -> GState {
        GState {
            ctm,
            fill: PaintColor::gray0(),
            stroke: PaintColor::gray0(),
            line_width: 1.0,
            cap: LineCap::Butt,
            join: LineJoin::Miter,
            miter: 10.0,
            dash: (Vec::new(), 0.0),
            fill_alpha: 1.0,
            stroke_alpha: 1.0,
            blend: BlendMode::Normal,
            smask: None,
            font: None,
            font_size: 0.0,
            char_spacing: 0.0,
            word_spacing: 0.0,
            hscale: 1.0,
            leading: 0.0,
            rise: 0.0,
            render_mode: 0,
            clip: Rect::new(-1e9, -1e9, 2e9, 2e9),
        }
    }
}

#[derive(Clone, Copy)]
enum Seg {
    Move(f64, f64),
    Line(f64, f64),
    Cubic(f64, f64, f64, f64, f64, f64),
    Close,
}

/// Algo abierto en la display list que el `Q` correspondiente cierra.
enum Open {
    Clip,
    Layer,
    /// Capa de contenido con mascara suave: al cerrarla se pinta la mascara.
    Masked(Rc<SoftMask>),
}

/// Contexto de un stream de contenido (pagina, formulario, patron, glifo de Type3).
/// De quien son los recursos de un stream: identifica sus fuentes directas sin comparar
/// diccionarios.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
enum ResKey {
    Page,
    /// El diccionario de recursos indirecto.
    Res(Ref),
    /// El objeto (formulario, patron) que lleva sus recursos directos. Distinto de `Res`: un
    /// formulario puede usar como recursos otro objeto que tiene los suyos directos.
    Owner(Ref),
}

/// Clave de los recursos `/Resources` de `owner`: los suyos (por su referencia o la del dueño) o,
/// si no tiene, los heredados.
fn res_key(entry: Option<&Object>, owner: Option<Ref>, inherited: Option<ResKey>) -> Option<ResKey> {
    match entry {
        Some(Object::Ref(r)) => Some(ResKey::Res(*r)),
        Some(_) => owner.map(ResKey::Owner),
        None => inherited,
    }
}

/// Recursos de un stream hijo (formulario, patron, glifo): los suyos (`own`, ya resueltos) o,
/// si no tiene, los de `frame` compartidos, sin copiarlos: un formulario sin recursos pintado mil
/// veces no copia mil veces los de la pagina.
fn inherit(own: Option<Object>, frame: &Frame) -> Option<Rc<Dict>> {
    match own {
        Some(o) => o.as_dict().cloned().map(Rc::new),
        None => frame.resources.clone(),
    }
}

struct Frame {
    /// Recursos del stream; compartidos, no copiados, con los formularios, patrones y glifos que
    /// los heredan.
    resources: Option<Rc<Dict>>,
    /// De quien son `resources` (`None`: sin cache de fuentes directas).
    res_key: Option<ResKey>,
    /// Matriz base del stream: la de los patrones que use.
    base: M,
    /// Glifo de Type3 con `d1`: los operadores de color se ignoran.
    uncolored: bool,
}

struct Painter<'a> {
    doc: &'a Document,
    fonts: &'a dyn FontSource,
    b: Builder,
    gs: GState,
    stack: Vec<(GState, usize)>,
    open: Vec<Open>,
    path: Vec<Seg>,
    cur: (f64, f64),
    start: (f64, f64),
    pending_clip: Option<FillRule>,
    // Texto.
    tm: M,
    tlm: M,
    text_clip: Option<Path>,
    // Limites y estado de la pagina.
    ops: u64,
    forms: Vec<Ref>,
    images: HashMap<Ref, Option<Arc<Image>>>,
    font_cache: HashMap<Ref, Option<Rc<PdfFont>>>,
    /// Fuentes directas ya cargadas, por sus recursos y su nombre.
    direct_fonts: HashMap<(ResKey, Vec<u8>), Option<Rc<PdfFont>>>,
    /// Programas de fuente ya leidos, por la referencia de su stream.
    programs: crate::font::Programs,
    /// Sombreados ya analizados, por referencia.
    shadings: HashMap<Ref, Option<Rc<Shading>>>,
    /// Contenido ya decodificado de los formularios, por referencia, y lo que ocupa.
    form_data: HashMap<Ref, Rc<Vec<u8>>>,
    form_bytes: usize,
    masks: usize,
    skipped: u32,
    /// Contenido opcional apagado (`/OC`) y anidado de `BDC` dentro de el.
    oc_off: HashSet<Ref>,
    hidden: Vec<bool>,
    /// Tamano de la pagina en pixeles (para mascaras y sombreados).
    size: (u32, u32),
    /// Pila de estados al empezar el stream en curso: su `Q` no baja de ahi.
    depth_floor: usize,
    /// Elementos de `b` ya cobrados a la memoria de la pagina.
    listed: usize,
    /// Pagina -> dispositivo (para las anotaciones).
    page_ctm: M,
}

fn num(o: &Object) -> f64 {
    o.as_f64().unwrap_or(0.0)
}

fn nums<const N: usize>(a: &[Object]) -> Option<[f64; N]> {
    if a.len() < N {
        return None;
    }
    let mut v = [0.0; N];
    for (i, x) in a[a.len() - N..].iter().enumerate() {
        v[i] = x.as_f64()?;
    }
    Some(v)
}

fn blend_mode(o: &Object) -> BlendMode {
    let n = match o {
        Object::Array(a) => a.first().and_then(Object::as_name),
        o => o.as_name(),
    };
    match n.unwrap_or(b"Normal") {
        b"Multiply" => BlendMode::Multiply,
        b"Screen" => BlendMode::Screen,
        b"Overlay" => BlendMode::Overlay,
        b"Darken" => BlendMode::Darken,
        b"Lighten" => BlendMode::Lighten,
        b"ColorDodge" => BlendMode::ColorDodge,
        b"ColorBurn" => BlendMode::ColorBurn,
        b"HardLight" => BlendMode::HardLight,
        b"SoftLight" => BlendMode::SoftLight,
        b"Difference" => BlendMode::Difference,
        b"Exclusion" => BlendMode::Exclusion,
        b"Hue" => BlendMode::Hue,
        b"Saturation" => BlendMode::Saturation,
        b"Color" => BlendMode::Color,
        b"Luminosity" => BlendMode::Luminosity,
        _ => BlendMode::Normal,
    }
}

impl Document {
    /// Tamano de la pagina en pixeles a `scale` pixeles por punto (con su rotacion).
    pub fn page_size(&self, page: &Page, scale: f64) -> (u32, u32) {
        let c = page.crop_box;
        let (w, h) = ((c[2] - c[0]).abs(), (c[3] - c[1]).abs());
        let (w, h) = if page.rotate % 180 == 0 { (w, h) } else { (h, w) };
        let s = if scale.is_finite() { scale.clamp(1e-3, MAX_SCALE) } else { 1.0 };
        let px = |v: f64| ((v * s).round().max(1.0) as u64).min(MAX_PAGE_SIDE as u64) as u32;
        (px(w), px(h))
    }

    /// Pinta una pagina a `scale` pixeles por punto. Las fuentes no incrustadas se piden a `fonts`.
    pub fn render(&self, page: &Page, scale: f64, fonts: &dyn FontSource) -> Rendered {
        let s = if scale.is_finite() { scale.clamp(1e-3, MAX_SCALE) } else { 1.0 };
        let (w, h) = self.page_size(page, s);
        let c = page.crop_box;
        // Pagina -> dispositivo: recorte arriba a la izquierda, y hacia abajo, y la rotacion.
        let base: M = match page.rotate {
            90 => [0.0, s, s, 0.0, -c[1] * s, -c[0] * s],
            180 => [-s, 0.0, 0.0, s, c[2] * s, -c[1] * s],
            270 => [0.0, -s, -s, 0.0, c[3] * s, c[2] * s],
            _ => [s, 0.0, 0.0, -s, -c[0] * s, c[3] * s],
        };
        let ((list, error, skipped), work) = self.with_page_budget(|| {
            let mut p = Painter::new(self, fonts, base, (w, h));
            p.b.rect(Rect::new(0.0, 0.0, w as f32, h as f32), Color::WHITE);
            p.b.push_clip_rect(Rect::new(0.0, 0.0, w as f32, h as f32));
            let res = page.resources.as_deref().and_then(|r| r.as_dict().cloned());
            let mut error = p.page_content(page, res.clone()).err();
            if error.is_none()
                && let Err(e) = p.annotations(page)
            {
                error = Some(e);
            }
            p.close_all();
            (p.b.finish(), error, p.skipped)
        });
        Rendered { list, width: w, height: h, error, skipped, work }
    }
}

impl<'a> Painter<'a> {
    fn new(doc: &'a Document, fonts: &'a dyn FontSource, ctm: M, size: (u32, u32)) -> Painter<'a> {
        let oc_off = doc.catalog().ok().map(|c| optional_content_off(doc, &c)).unwrap_or_default();
        Painter {
            doc,
            fonts,
            b: Builder::new(),
            gs: GState::new(ctm),
            stack: Vec::new(),
            open: Vec::new(),
            path: Vec::new(),
            cur: (0.0, 0.0),
            start: (0.0, 0.0),
            pending_clip: None,
            tm: IDENTITY,
            tlm: IDENTITY,
            text_clip: None,
            ops: 0,
            forms: Vec::new(),
            images: HashMap::new(),
            font_cache: HashMap::new(),
            direct_fonts: HashMap::new(),
            programs: Default::default(),
            shadings: HashMap::new(),
            form_data: HashMap::new(),
            form_bytes: 0,
            masks: 0,
            skipped: 0,
            oc_off,
            hidden: Vec::new(),
            size,
            depth_floor: 0,
            listed: 0,
            page_ctm: ctm,
        }
    }

    fn page_content(&mut self, page: &Page, res: Option<Dict>) -> Result<(), Error> {
        let Some(contents) = page.dict.get("Contents") else { return Ok(()) };
        let contents = self.doc.resolve(contents)?;
        let mut data = Vec::new();
        let streams: Vec<Object> = match contents {
            Object::Array(a) => a,
            o => vec![o],
        };
        for s in streams.iter().take(4096) {
            let s = self.doc.resolve(s)?;
            if let Some(s) = s.as_stream() {
                match self.doc.stream_bytes(s) {
                    Ok(b) => {
                        data.extend_from_slice(&b);
                        data.push(b'\n');
                    }
                    Err(Error::Limit(m)) => return Err(Error::Limit(m)),
                    Err(_) => self.skipped += 1,
                }
            }
        }
        let base = self.gs.ctm;
        self.run(&data, Frame { resources: res.map(Rc::new), res_key: Some(ResKey::Page), base, uncolored: false })
    }

    /// Cierra todo lo que quede abierto (contenido con `q` sin su `Q`).
    fn close_all(&mut self) {
        while let Some(o) = self.open.pop() {
            self.close_open(o);
        }
    }

    fn close_open(&mut self, o: Open) {
        match o {
            Open::Clip => {
                self.b.pop_clip();
            }
            Open::Layer => {
                self.b.pop_layer();
            }
            Open::Masked(m) => {
                if let Some(img) = self.mask_image(&m) {
                    self.b.push_layer(1.0, BlendMode::DestinationIn, Vec::new());
                    self.b.draw_image(&img, Rect::new(0.0, 0.0, self.size.0 as f32, self.size.1 as f32), ImageQuality::High);
                    self.b.pop_layer();
                }
                self.b.pop_layer();
            }
        }
    }

    fn push_open(&mut self, o: Open) -> bool {
        if self.open.len() >= MAX_OPEN {
            return false;
        }
        self.open.push(o);
        true
    }

    /// Tope de elementos de la lista, y su memoria: cada elemento nuevo se cobra
    /// (`LIST_ITEM_BYTES`); los puntos de los trazados, al grabarlos ([`Painter::hold`]).
    fn check_items(&mut self) -> Result<(), Error> {
        let n = self.b.len();
        if n > MAX_ITEMS {
            return Err(Error::Limit("elementos de la pagina"));
        }
        if n > self.listed {
            self.doc.budget().decoded((n - self.listed) * LIST_ITEM_BYTES)?;
            self.listed = n;
        }
        Ok(())
    }

    /// Memoria de los puntos de un trazado que se graba en la lista.
    fn hold(&self, p: &Path) -> Result<(), Error> {
        self.doc.budget().decoded(p.points.capacity() * std::mem::size_of::<Point>())
    }

    /// Interpreta un stream de contenido.
    fn run(&mut self, data: &[u8], frame: Frame) -> Result<(), Error> {
        let mut c = Content::new(data, self.doc);
        let stack_base = self.stack.len();
        let floor = std::mem::replace(&mut self.depth_floor, stack_base);
        let hidden_base = self.hidden.len();
        let res = frame.resources.clone();
        loop {
            let op = match c.next(self.doc) {
                Ok(Some(op)) => op,
                Ok(None) => break,
                Err(Error::Limit(m)) => {
                    self.unwind(stack_base);
                    self.depth_floor = floor;
                    return Err(Error::Limit(m));
                }
                Err(_) => {
                    self.skipped += 1;
                    break;
                }
            };
            self.ops += 1;
            if self.ops > self.doc.limits().max_ops_per_page {
                self.unwind(stack_base);
                self.depth_floor = floor;
                return Err(Error::Limit("operadores de la pagina"));
            }
            let r = match op {
                Op::Op(name, args) => self.op(name, &args, res.as_deref(), &frame).and_then(|()| self.doc.charge_functions()),
                Op::InlineImage(dict, bytes) => {
                    if self.is_hidden() {
                        Ok(())
                    } else {
                        let decoded = self.doc.inline_data(&dict, bytes);
                        decoded.and_then(|d| self.draw_image_data(&dict, d, res.as_deref(), None))
                    }
                }
            };
            match r {
                Ok(()) => {}
                Err(Error::Limit(m)) => {
                    self.unwind(stack_base);
                    self.depth_floor = floor;
                    return Err(Error::Limit(m));
                }
                Err(_) => self.skipped += 1,
            }
            if let Err(e) = self.check_items() {
                self.unwind(stack_base);
                self.depth_floor = floor;
                return Err(e);
            }
        }
        // `q` sin `Q` dentro del stream: se cierran aqui (8.4.2).
        self.unwind(stack_base);
        self.hidden.truncate(hidden_base);
        self.depth_floor = floor;
        Ok(())
    }

    fn unwind(&mut self, to: usize) {
        while self.stack.len() > to {
            self.restore();
        }
    }

    fn save(&mut self) -> Result<(), Error> {
        if self.stack.len() >= self.doc.limits().max_gstate_depth {
            return Err(Error::Limit("pila de estados graficos"));
        }
        self.stack.push((self.gs.clone(), self.open.len()));
        Ok(())
    }

    fn restore(&mut self) {
        let Some((gs, open)) = self.stack.pop() else { return };
        while self.open.len() > open {
            if let Some(o) = self.open.pop() {
                self.close_open(o);
            }
        }
        self.gs = gs;
    }

    fn is_hidden(&self) -> bool {
        self.hidden.iter().any(|&h| h)
    }

    /// Recurso `name` de la categoria `cat`. Solo se copia la entrada (cobrada si es grande),
    /// nunca la categoria entera.
    fn resource(&self, res: Option<&Dict>, cat: &str, name: &[u8]) -> Result<Option<Object>, Error> {
        let Some(res) = res else { return Ok(None) };
        let key = String::from_utf8_lossy(name);
        let shared;
        let d = match res.get(cat) {
            None => return Ok(None),
            Some(Object::Ref(r)) => {
                shared = self.doc.resolve_shared(&self.doc.get(*r)?)?;
                &*shared
            }
            Some(o) => o,
        };
        let Some(d) = d.as_dict() else { return Ok(None) };
        d.get(&key).map(|o| self.doc.copy(o)).transpose()
    }

    fn op(&mut self, name: &[u8], a: &[Object], res: Option<&Dict>, frame: &Frame) -> Result<(), Error> {
        let n = |i: usize| a.get(i).map(num).unwrap_or(0.0);
        match name {
            // Estado grafico.
            b"q" => self.save()?,
            b"Q" => {
                if self.stack.len() > self.depth_base() {
                    self.restore();
                }
            }
            b"cm" => {
                if let Some(m) = nums::<6>(a) {
                    let ctm = concat(&m, &self.gs.ctm);
                    if finite(&ctm) {
                        self.gs.ctm = ctm;
                    }
                }
            }
            b"w" => self.gs.line_width = n(0).abs(),
            b"J" => {
                self.gs.cap = match n(0) as i64 {
                    1 => LineCap::Round,
                    2 => LineCap::Square,
                    _ => LineCap::Butt,
                }
            }
            b"j" => {
                self.gs.join = match n(0) as i64 {
                    1 => LineJoin::Round,
                    2 => LineJoin::Bevel,
                    _ => LineJoin::Miter,
                }
            }
            b"M" => self.gs.miter = n(0).max(1.0),
            b"d" => {
                let arr = a.first().and_then(Object::as_array).unwrap_or(&[]);
                let v: Vec<f64> = arr.iter().take(rsm_gfx::path::MAX_DASHES).map(|x| num(x).abs()).collect();
                self.gs.dash = if v.iter().all(|&x| x == 0.0) { (Vec::new(), 0.0) } else { (v, n(1)) };
            }
            b"ri" | b"i" => {}
            b"gs" => {
                if let Some(Object::Name(nm)) = a.first()
                    && let Some(g) = self.resource(res, "ExtGState", nm)?
                {
                    self.ext_gstate(&g, res)?;
                }
            }
            // Trazados.
            b"m" => {
                if let Some([x, y]) = nums::<2>(a) {
                    self.add(Seg::Move(x, y))?;
                    self.cur = (x, y);
                    self.start = (x, y);
                }
            }
            b"l" => {
                if let Some([x, y]) = nums::<2>(a) {
                    if self.path.is_empty() {
                        self.add(Seg::Move(self.cur.0, self.cur.1))?;
                    }
                    self.add(Seg::Line(x, y))?;
                    self.cur = (x, y);
                }
            }
            b"c" | b"v" | b"y" => {
                let (p, ok) = match name {
                    b"c" => (nums::<6>(a), true),
                    b"v" => (nums::<4>(a).map(|v| [self.cur.0, self.cur.1, v[0], v[1], v[2], v[3]]), true),
                    _ => (nums::<4>(a).map(|v| [v[0], v[1], v[2], v[3], v[2], v[3]]), true),
                };
                if let (Some(p), true) = (p, ok) {
                    if self.path.is_empty() {
                        self.add(Seg::Move(self.cur.0, self.cur.1))?;
                    }
                    self.add(Seg::Cubic(p[0], p[1], p[2], p[3], p[4], p[5]))?;
                    self.cur = (p[4], p[5]);
                }
            }
            b"h" => {
                if !self.path.is_empty() {
                    self.add(Seg::Close)?;
                    self.cur = self.start;
                }
            }
            b"re" => {
                if let Some([x, y, w, h]) = nums::<4>(a) {
                    self.add(Seg::Move(x, y))?;
                    self.add(Seg::Line(x + w, y))?;
                    self.add(Seg::Line(x + w, y + h))?;
                    self.add(Seg::Line(x, y + h))?;
                    self.add(Seg::Close)?;
                    self.cur = (x, y);
                    self.start = (x, y);
                }
            }
            // Pintura de trazados.
            b"S" | b"s" | b"f" | b"F" | b"f*" | b"B" | b"B*" | b"b" | b"b*" | b"n" => {
                if matches!(name, b"s" | b"b" | b"b*") && !self.path.is_empty() {
                    self.add(Seg::Close)?;
                }
                let fill = match name {
                    b"f" | b"F" | b"B" | b"b" => Some(FillRule::NonZero),
                    b"f*" | b"B*" | b"b*" => Some(FillRule::EvenOdd),
                    _ => None,
                };
                let stroke = matches!(name, b"S" | b"s" | b"B" | b"B*" | b"b" | b"b*");
                if !self.is_hidden() {
                    if let Some(rule) = fill {
                        self.fill_current(rule, res, frame)?;
                    }
                    if stroke {
                        self.stroke_current()?;
                    }
                }
                if let Some(rule) = self.pending_clip.take() {
                    let p = self.device_path(&self.gs.ctm.clone());
                    self.clip(p, rule)?;
                }
                self.path.clear();
            }
            b"W" => self.pending_clip = Some(FillRule::NonZero),
            b"W*" => self.pending_clip = Some(FillRule::EvenOdd),
            // Color.
            b"CS" | b"cs" => {
                if frame.uncolored {
                    return Ok(());
                }
                let cs = match a.first() {
                    Some(o) => ColorSpace::parse(self.doc, o, res)?,
                    None => return Ok(()),
                };
                let pc = PaintColor { comps: cs.initial(), cs: Rc::new(cs), pattern: None };
                if name == b"CS" {
                    self.gs.stroke = pc;
                } else {
                    self.gs.fill = pc;
                }
            }
            b"SC" | b"SCN" | b"sc" | b"scn" => {
                if frame.uncolored {
                    return Ok(());
                }
                let stroke = name[0] == b'S';
                let pc = if stroke { &mut self.gs.stroke } else { &mut self.gs.fill };
                let pattern = a.last().filter(|o| o.as_name().is_some()).cloned();
                let comps: Vec<f64> = a.iter().filter_map(Object::as_f64).take(32).collect();
                if matches!(pc.cs.as_ref(), ColorSpace::Pattern(_)) {
                    pc.pattern = pattern;
                    pc.comps = comps;
                } else if !comps.is_empty() {
                    pc.comps = comps;
                }
            }
            b"G" | b"g" | b"RG" | b"rg" | b"K" | b"k" => {
                if frame.uncolored {
                    return Ok(());
                }
                let (cs, k) = match name {
                    b"G" | b"g" => (ColorSpace::Gray, 1),
                    b"RG" | b"rg" => (ColorSpace::Rgb, 3),
                    _ => (ColorSpace::Cmyk, 4),
                };
                let comps: Vec<f64> = a.iter().rev().take(k).rev().map(num).collect();
                let pc = PaintColor { cs: Rc::new(cs), comps, pattern: None };
                if name[0].is_ascii_uppercase() {
                    self.gs.stroke = pc;
                } else {
                    self.gs.fill = pc;
                }
            }
            // Sombreados, imagenes y formularios.
            b"sh" => {
                if self.is_hidden() {
                    return Ok(());
                }
                if let Some(Object::Name(nm)) = a.first()
                    && let Some(s) = self.resource(res, "Shading", nm)?
                {
                    let Some(sh) = self.shading(&s, res)? else { return Ok(()) };
                    let (w, h) = self.size;
                    let area = Path::rect(Rect::new(0.0, 0.0, w as f32, h as f32));
                    let ctm = self.gs.ctm;
                    let alpha = self.gs.fill_alpha;
                    self.with_blend(alpha, |p| p.paint_shading(&sh, &ctm, area, false))??;
                }
            }
            b"Do" => {
                self.charge(DO_STEPS)?;
                if self.is_hidden() {
                    return Ok(());
                }
                if let Some(Object::Name(nm)) = a.first()
                    && let Some(x) = self.resource(res, "XObject", nm)?
                {
                    self.xobject(&x, res, frame)?;
                }
            }
            // Texto.
            b"BT" => {
                self.tm = IDENTITY;
                self.tlm = IDENTITY;
                self.text_clip = None;
            }
            b"ET" => {
                if let Some(p) = self.text_clip.take() {
                    self.clip(p, FillRule::NonZero)?;
                }
            }
            b"Tc" => self.gs.char_spacing = n(0),
            b"Tw" => self.gs.word_spacing = n(0),
            b"Tz" => self.gs.hscale = n(0) / 100.0,
            b"TL" => self.gs.leading = n(0),
            b"Tr" => self.gs.render_mode = n(0) as i64,
            b"Ts" => self.gs.rise = n(0),
            b"Tf" => {
                self.gs.font_size = a.get(1).map(num).unwrap_or(0.0);
                if let Some(Object::Name(nm)) = a.first() {
                    let key = frame.res_key.map(|k| (k, nm.clone()));
                    self.gs.font = match key.as_ref().and_then(|k| self.direct_fonts.get(k)) {
                        Some(f) => f.clone(),
                        None => match self.resource(res, "Font", nm)? {
                            Some(f) => self.load_font(&f, key)?,
                            None => None,
                        },
                    };
                }
            }
            b"Td" | b"TD" => {
                if let Some([x, y]) = nums::<2>(a) {
                    if name == b"TD" {
                        self.gs.leading = -y;
                    }
                    self.tlm = concat(&[1.0, 0.0, 0.0, 1.0, x, y], &self.tlm);
                    self.tm = self.tlm;
                }
            }
            b"Tm" => {
                if let Some(m) = nums::<6>(a)
                    && finite(&m)
                {
                    self.tlm = m;
                    self.tm = m;
                }
            }
            b"T*" => self.next_line(),
            b"Tj" | b"'" | b"\"" => {
                if name == b"\"" {
                    self.gs.word_spacing = n(0);
                    self.gs.char_spacing = n(1);
                }
                if name != b"Tj" {
                    self.next_line();
                }
                if let Some(Object::Str(s)) = a.last() {
                    self.show(&[Object::Str(s.clone())], res, frame)?;
                }
            }
            b"TJ" => {
                if let Some(Object::Array(arr)) = a.last() {
                    self.show(arr, res, frame)?;
                }
            }
            // Glifos de Type3.
            b"d0" | b"d1" => {}
            // Contenido marcado y opcional.
            b"BDC" => {
                let hide = match (a.first(), a.get(1)) {
                    (Some(tag), Some(props)) if tag.is_name("OC") => self.oc_hidden(props, res)?,
                    _ => false,
                };
                self.hidden.push(hide);
            }
            b"BMC" => self.hidden.push(false),
            b"EMC" => {
                self.hidden.pop();
            }
            b"MP" | b"DP" | b"BX" | b"EX" => {}
            _ => {}
        }
        Ok(())
    }

    /// Profundidad de pila del stream en curso (un `Q` de mas no sale de el).
    fn depth_base(&self) -> usize {
        self.depth_floor
    }
}

/// Trazado de `rsm-gfx` con los puntos llevados por `m`.
/// Largo aproximado de un trazado (sus puntos unidos por rectas).
fn path_length(p: &Path) -> f64 {
    p.points.windows(2).map(|w| ((w[1].x - w[0].x) as f64).hypot((w[1].y - w[0].y) as f64)).filter(|l| l.is_finite()).sum()
}

fn transform_path(p: &Path, m: &M) -> Path {
    let mut out = Path::new();
    out.verbs = p.verbs.clone();
    out.points = p
        .points
        .iter()
        .map(|q| {
            let (x, y) = apply(m, q.x as f64, q.y as f64);
            Point::new(x as f32, y as f32)
        })
        .collect();
    out
}

/// Anade a `out` el trazado `p` llevado por `m`.
fn append_path(out: &mut Path, p: &Path, m: &M) {
    out.verbs.extend_from_slice(&p.verbs);
    out.points.extend(p.points.iter().map(|q| {
        let (x, y) = apply(m, q.x as f64, q.y as f64);
        Point::new(x as f32, y as f32)
    }));
}

fn rect_path(r: &[f64; 4], m: &M) -> Path {
    let mut p = Path::new();
    let pts = [(r[0], r[1]), (r[2], r[1]), (r[2], r[3]), (r[0], r[3])];
    for (i, (x, y)) in pts.iter().enumerate() {
        let (dx, dy) = apply(m, *x, *y);
        if i == 0 {
            p.move_to(dx as f32, dy as f32);
        } else {
            p.line_to(dx as f32, dy as f32);
        }
    }
    p.close();
    p
}

fn get_rect(doc: &Document, d: &Dict, key: &str) -> Option<[f64; 4]> {
    let o = doc.get_key(d, key).ok()??;
    let a = o.as_array()?;
    let v: Vec<f64> = a.iter().take(4).map(|x| doc.resolve(x).ok().and_then(|x| x.as_f64()).unwrap_or(f64::NAN)).collect();
    if v.len() != 4 || v.iter().any(|x| !x.is_finite()) {
        return None;
    }
    Some([v[0].min(v[2]), v[1].min(v[3]), v[0].max(v[2]), v[1].max(v[3])])
}

fn get_matrix(doc: &Document, d: &Dict, key: &str) -> M {
    let Ok(Some(o)) = doc.get_key(d, key) else { return IDENTITY };
    let Some(a) = o.as_array() else { return IDENTITY };
    let v: Vec<f64> = a.iter().take(6).map(|x| doc.resolve(x).ok().and_then(|x| x.as_f64()).unwrap_or(f64::NAN)).collect();
    if v.len() != 6 || v.iter().any(|x| !x.is_finite()) {
        return IDENTITY;
    }
    [v[0], v[1], v[2], v[3], v[4], v[5]]
}

/// Grupos de contenido opcional apagados en la configuracion por defecto.
fn optional_content_off(doc: &Document, cat: &Dict) -> HashSet<Ref> {
    let mut off = HashSet::new();
    let Ok(Some(ocp)) = doc.get_key(cat, "OCProperties") else { return off };
    let Some(ocp) = ocp.as_dict() else { return off };
    let Ok(Some(d)) = doc.get_key(ocp, "D") else { return off };
    let Some(d) = d.as_dict() else { return off };
    let refs =
        |o: Option<Object>| -> Vec<Ref> { o.and_then(|o| o.as_array().map(|a| a.iter().take(65536).filter_map(Object::as_ref).collect())).unwrap_or_default() };
    if doc.get_key(d, "BaseState").ok().flatten().is_some_and(|b| b.is_name("OFF")) {
        let on: HashSet<Ref> = refs(doc.get_key(d, "ON").ok().flatten()).into_iter().collect();
        for r in refs(doc.get_key(ocp, "OCGs").ok().flatten()) {
            if !on.contains(&r) {
                off.insert(r);
            }
        }
    }
    off.extend(refs(doc.get_key(d, "OFF").ok().flatten()));
    off
}

impl Painter<'_> {
    fn add(&mut self, s: Seg) -> Result<(), Error> {
        if self.path.len() >= MAX_PATH_SEGMENTS {
            return Err(Error::Limit("segmentos de un trazado"));
        }
        self.path.push(s);
        Ok(())
    }

    /// El trazado en curso llevado por `m`.
    fn device_path(&self, m: &M) -> Path {
        let mut p = Path::new();
        let t = |x: f64, y: f64| {
            let (a, b) = apply(m, x, y);
            (a as f32, b as f32)
        };
        let mut open = false;
        for s in &self.path {
            match *s {
                Seg::Move(x, y) => {
                    let (a, b) = t(x, y);
                    p.move_to(a, b);
                    open = true;
                }
                Seg::Line(x, y) if open => {
                    let (a, b) = t(x, y);
                    p.line_to(a, b);
                }
                Seg::Cubic(x1, y1, x2, y2, x, y) if open => {
                    let (a1, b1) = t(x1, y1);
                    let (a2, b2) = t(x2, y2);
                    let (a, b) = t(x, y);
                    p.cubic_to(a1, b1, a2, b2, a, b);
                }
                Seg::Close if open => {
                    p.close();
                }
                _ => {}
            }
        }
        p
    }

    fn clip(&mut self, p: Path, rule: FillRule) -> Result<(), Error> {
        self.hold(&p)?;
        if self.push_open(Open::Clip) {
            self.gs.clip = self.gs.clip.intersect(&p.bounds());
            self.b.push_clip_path(p, rule);
        }
        Ok(())
    }

    /// Cobra una capa que se rasteriza en `region` (en el dispositivo): se crea vacia en toda
    /// ella y luego se compone sobre lo de debajo.
    fn charge_layer(&self, region: Rect) -> Result<(), Error> {
        self.charge(1 + (LAYER_WEIGHT * self.area_px(region) / AREA_PER_STEP) as u64)
    }

    /// Pinta con una capa de opacidad o mezcla si hace falta, cobrada por el area del recorte.
    fn with_blend<R>(&mut self, alpha: f64, f: impl FnOnce(&mut Self) -> R) -> Result<R, Error> {
        let layer = alpha < 1.0 || self.gs.blend != BlendMode::Normal;
        if layer {
            self.charge_layer(self.gs.clip)?;
            self.b.push_layer(alpha.clamp(0.0, 1.0) as f32, self.gs.blend, Vec::new());
        }
        let r = f(self);
        if layer {
            self.b.pop_layer();
        }
        Ok(r)
    }

    fn fill_current(&mut self, rule: FillRule, res: Option<&Dict>, frame: &Frame) -> Result<(), Error> {
        let ctm = self.gs.ctm;
        let p = self.device_path(&ctm);
        if p.is_empty() {
            return Ok(());
        }
        let fill = self.gs.fill.clone();
        let alpha = self.gs.fill_alpha;
        self.paint_area(p, rule, &fill, alpha, res, frame)
    }

    /// Rellena un trazado de dispositivo con un color o un patron.
    fn paint_area(&mut self, p: Path, rule: FillRule, pc: &PaintColor, alpha: f64, res: Option<&Dict>, frame: &Frame) -> Result<(), Error> {
        if pc.cs.paints_nothing() {
            return Ok(());
        }
        if let (ColorSpace::Pattern(_), Some(Object::Name(nm))) = (pc.cs.as_ref(), &pc.pattern) {
            let Some(pat) = self.resource(res, "Pattern", nm)? else { return Ok(()) };
            return self.paint_pattern(&pat, p, rule, pc, alpha, res, frame);
        }
        self.charge(self.fill_cost(&p))?;
        self.hold(&p)?;
        let normal = self.gs.blend == BlendMode::Normal;
        let c = color(pc.rgb(), if normal { alpha as f32 } else { 1.0 });
        if normal {
            self.b.fill_path(p, rule, c);
        } else {
            self.with_blend(alpha, |s| {
                s.b.fill_path(p, rule, c);
            })?;
        }
        Ok(())
    }

    fn stroke_current(&mut self) -> Result<(), Error> {
        let ctm = self.gs.ctm;
        if self.path.is_empty() || invert(&ctm).is_none() || self.gs.stroke.cs.paints_nothing() {
            return Ok(());
        }
        // Coste: el trazado en el dispositivo, su area aproximada (largo por ancho) y los
        // tramos de su discontinuo.
        let dev = self.device_path(&ctm);
        let sc = scale_of(&ctm);
        let len = path_length(&dev);
        let width_px = (self.gs.line_width * sc).max(1.0);
        let period: f64 = self.gs.dash.0.iter().sum::<f64>() * sc;
        let dashes = if period > 0.0 { (len / period).min(DASH_SEGMENTS as f64) * 4.0 } else { 0.0 };
        self.charge(1 + dev.points.len() as u64 + (len * width_px / AREA_PER_STEP).min(1e15) as u64 + dashes as u64)?;
        let user = self.device_path(&IDENTITY);
        self.hold(&user)?;
        let sc = scale_of(&ctm);
        // Ninguna linea mas fina que un pixel (como los lectores reales).
        let mut width = self.gs.line_width;
        if width * sc < 1.0 && sc > 0.0 {
            width = 1.0 / sc;
        }
        let stroke = Stroke {
            width: width as f32,
            cap: self.gs.cap,
            join: self.gs.join,
            miter_limit: self.gs.miter as f32,
            dashes: self.gs.dash.0.iter().map(|&d| d as f32).collect(),
            dash_offset: self.gs.dash.1 as f32,
        };
        let alpha = self.gs.stroke_alpha;
        let normal = self.gs.blend == BlendMode::Normal;
        let c = color(self.gs.stroke.rgb(), if normal { alpha as f32 } else { 1.0 });
        let draw = |s: &mut Self| {
            s.b.push_transform(to_t(&ctm));
            s.b.stroke_path(user, stroke, c);
            s.b.pop_transform();
        };
        if normal {
            draw(self);
        } else {
            self.with_blend(alpha, draw)?;
        }
        Ok(())
    }

    /// Cobra `n` pasos al presupuesto de la pagina.
    fn charge(&self, n: u64) -> Result<(), Error> {
        self.doc.budget().steps(n)
    }

    /// Coste estimado de rasterizar un relleno de `p` (en el dispositivo).
    fn fill_cost(&self, p: &Path) -> u64 {
        1 + p.points.len() as u64 + (self.area_px(p.bounds()) / AREA_PER_STEP) as u64
    }

    /// Area en pixeles de `r` dentro de la pagina.
    fn area_px(&self, r: Rect) -> f64 {
        let b = r.intersect(&Rect::new(0.0, 0.0, self.size.0 as f32, self.size.1 as f32));
        if b.is_empty() || !b.is_finite() { 0.0 } else { b.w as f64 * b.h as f64 }
    }

    fn ext_gstate(&mut self, g: &Object, res: Option<&Dict>) -> Result<(), Error> {
        let g = self.doc.resolve(g)?;
        let Some(d) = g.as_dict() else { return Ok(()) };
        let doc = self.doc;
        for (k, _) in &d.0 {
            let v = doc.get_key(d, &String::from_utf8_lossy(k))?.unwrap_or_default();
            match k.as_slice() {
                b"LW" => self.gs.line_width = num(&v).abs(),
                b"LC" => self.gs.cap = [LineCap::Butt, LineCap::Round, LineCap::Square][(num(&v).max(0.0) as usize).min(2)],
                b"LJ" => self.gs.join = [LineJoin::Miter, LineJoin::Round, LineJoin::Bevel][(num(&v).max(0.0) as usize).min(2)],
                b"ML" => self.gs.miter = num(&v).max(1.0),
                b"D" => {
                    if let Some(a) = v.as_array() {
                        let arr: Vec<f64> = a
                            .first()
                            .map(|x| doc.resolve(x))
                            .transpose()?
                            .and_then(|x| x.as_array().map(|y| y.iter().take(rsm_gfx::path::MAX_DASHES).map(|z| num(z).abs()).collect()))
                            .unwrap_or_default();
                        let phase = a.get(1).map(num).unwrap_or(0.0);
                        self.gs.dash = if arr.iter().all(|&x| x == 0.0) { (Vec::new(), 0.0) } else { (arr, phase) };
                    }
                }
                b"CA" => self.gs.stroke_alpha = num(&v).clamp(0.0, 1.0),
                b"ca" => self.gs.fill_alpha = num(&v).clamp(0.0, 1.0),
                b"BM" => self.gs.blend = blend_mode(&v),
                b"Font" => {
                    if let Some(a) = v.as_array()
                        && let Some(f) = a.first()
                    {
                        let f = f.clone();
                        self.gs.font = self.load_font(&f, None)?;
                        self.gs.font_size = a.get(1).map(num).unwrap_or(0.0);
                    }
                }
                b"SMask" => match &v {
                    Object::Dict(m) => self.set_soft_mask(m, res)?,
                    _ => {
                        // `/None`: se cierra la mascara abierta si es lo ultimo abierto.
                        if self.gs.smask.take().is_some()
                            && matches!(self.open.last(), Some(Open::Masked(_)))
                            && let Some(o) = self.open.pop()
                        {
                            self.close_open(o);
                        }
                    }
                },
                _ => {}
            }
        }
        Ok(())
    }

    fn set_soft_mask(&mut self, m: &Dict, res: Option<&Dict>) -> Result<(), Error> {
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
            self.charge_layer(self.gs.clip)?;
            self.charge_layer(self.gs.clip)?;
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
    fn mask_image(&mut self, m: &SoftMask) -> Option<Arc<Image>> {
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

    /// Fuente de `Tf`: con referencia o directa, se carga una vez por pagina. Las directas se
    /// recuerdan por `key` (sus recursos y su nombre).
    fn load_font(&mut self, f: &Object, key: Option<(ResKey, Vec<u8>)>) -> Result<Option<Rc<PdfFont>>, Error> {
        let r = f.as_ref();
        if let Some(r) = r
            && let Some(c) = self.font_cache.get(&r)
        {
            return Ok(c.clone());
        }
        self.charge(FONT_STEPS)?;
        let d = self.doc.resolve(f)?;
        let font = match d.as_dict().map(|d| PdfFont::load_with(self.doc, d, self.fonts, &mut self.programs)) {
            Some(Ok(f)) => Some(Rc::new(f)),
            Some(Err(Error::Limit(m))) => return Err(Error::Limit(m)),
            _ => None,
        };
        if font.is_none() {
            self.skipped += 1;
        }
        if let Some(r) = r {
            self.font_cache.insert(r, font.clone());
        } else if let Some(k) = key
            && self.direct_fonts.len() < MAX_DIRECT_FONTS
        {
            self.direct_fonts.insert(k, font.clone());
        }
        Ok(font)
    }

    fn next_line(&mut self) {
        self.tlm = concat(&[1.0, 0.0, 0.0, 1.0, 0.0, -self.gs.leading], &self.tlm);
        self.tm = self.tlm;
    }

    /// Muestra texto (`Tj` y `TJ`).
    fn show(&mut self, items: &[Object], res: Option<&Dict>, frame: &Frame) -> Result<(), Error> {
        let Some(font) = self.gs.font.clone() else { return Ok(()) };
        let (fs, th, rise) = (self.gs.font_size, self.gs.hscale, self.gs.rise);
        let mode = self.gs.render_mode;
        let (fill, stroke, clip) = (matches!(mode, 0 | 2 | 4 | 6), matches!(mode, 1 | 2 | 5 | 6), mode >= 4);
        let hidden = self.is_hidden();
        let mut run = Path::new();
        for it in items {
            match it {
                Object::Str(bytes) => {
                    for &code in bytes {
                        self.ops += 1;
                        if self.ops > self.doc.limits().max_ops_per_page {
                            return Err(Error::Limit("operadores de la pagina"));
                        }
                        let trm = concat(&[fs * th, 0.0, 0.0, fs, 0.0, rise], &concat(&self.tm, &self.gs.ctm));
                        if !hidden && finite(&trm) {
                            if font.type3.is_some() {
                                if fill || clip {
                                    self.type3_glyph(&font, code, &trm, frame)?;
                                }
                            } else if (fill || stroke || clip)
                                && let Some(o) = font.outline(code)
                            {
                                append_path(&mut run, &o, &concat(&font.glyph_matrix, &trm));
                                if run.points.len() > rsm_gfx::path::MAX_FLAT_POINTS / 8 {
                                    self.paint_text(std::mem::take(&mut run), fill, stroke, clip, res, frame)?;
                                }
                            }
                        }
                        let mut tx = font.width(code) as f64 * fs + self.gs.char_spacing;
                        if code == b' ' {
                            tx += self.gs.word_spacing;
                        }
                        self.tm = concat(&[1.0, 0.0, 0.0, 1.0, tx * th, 0.0], &self.tm);
                    }
                }
                o => {
                    if let Some(v) = o.as_f64() {
                        let tx = -v / 1000.0 * fs * th;
                        self.tm = concat(&[1.0, 0.0, 0.0, 1.0, tx, 0.0], &self.tm);
                    }
                }
            }
        }
        if !run.is_empty() {
            self.paint_text(run, fill, stroke, clip, res, frame)?;
        }
        Ok(())
    }

    fn paint_text(&mut self, run: Path, fill: bool, stroke: bool, clip: bool, res: Option<&Dict>, frame: &Frame) -> Result<(), Error> {
        if clip {
            let tc = self.text_clip.get_or_insert_with(Path::new);
            tc.verbs.extend_from_slice(&run.verbs);
            tc.points.extend_from_slice(&run.points);
        }
        if stroke {
            let sc = scale_of(&self.gs.ctm);
            let w = (self.gs.line_width * sc).max(1.0) as f32;
            let s = Stroke { width: w, cap: self.gs.cap, join: self.gs.join, miter_limit: self.gs.miter as f32, dashes: Vec::new(), dash_offset: 0.0 };
            let c = color(self.gs.stroke.rgb(), self.gs.stroke_alpha as f32);
            self.charge(self.fill_cost(&run) * 2)?;
            self.hold(&run)?;
            self.b.stroke_path(run.clone(), s, c);
        }
        if fill {
            let pc = self.gs.fill.clone();
            let alpha = self.gs.fill_alpha;
            self.paint_area(run, FillRule::NonZero, &pc, alpha, res, frame)?;
        }
        Ok(())
    }

    fn type3_glyph(&mut self, font: &PdfFont, code: u8, trm: &M, frame: &Frame) -> Result<(), Error> {
        let Some(t3) = &font.type3 else { return Ok(()) };
        let Some(Some(name)) = t3.names.get(code as usize) else { return Ok(()) };
        let Some(proc_) = t3.procs.get(&String::from_utf8_lossy(name)) else { return Ok(()) };
        let proc_ref = proc_.as_ref();
        let o = self.doc.resolve(proc_)?;
        let Some(s) = o.as_stream() else { return Ok(()) };
        if self.forms.len() >= self.doc.limits().max_form_depth || proc_ref.is_some_and(|r| self.forms.contains(&r)) {
            return Err(Error::Syntax("glifo de Type3 recursivo", 0));
        }
        let data = self.doc.stream_bytes(s)?;
        let uncolored = data.windows(2).take(256).any(|w| w == b"d1");
        let ctm = concat(&t3.matrix, trm);
        if !finite(&ctm) {
            return Ok(());
        }
        let resources = inherit(t3.resources.as_ref().map(|r| self.doc.resolve(r)).transpose()?, frame);
        let key = res_key(t3.resources.as_ref(), None, frame.res_key);
        self.save()?;
        self.gs.ctm = ctm;
        self.forms.push(proc_ref.unwrap_or(Ref::new(u32::MAX, 0)));
        let r = self.run(&data, Frame { resources, res_key: key, base: ctm, uncolored: uncolored || frame.uncolored });
        self.forms.pop();
        self.restore();
        r
    }

    fn oc_hidden(&mut self, props: &Object, res: Option<&Dict>) -> Result<bool, Error> {
        let o = match props {
            Object::Name(n) => match self.resource(res, "Properties", n)? {
                Some(o) => o,
                None => return Ok(false),
            },
            o => o.clone(),
        };
        self.oc_object_hidden(&o)
    }

    fn oc_object_hidden(&self, o: &Object) -> Result<bool, Error> {
        if self.oc_off.is_empty() {
            return Ok(false);
        }
        if let Some(r) = o.as_ref()
            && self.oc_off.contains(&r)
        {
            return Ok(true);
        }
        let d = self.doc.resolve(o)?;
        let Some(d) = d.as_dict() else { return Ok(false) };
        if d.name("Type") != Some(b"OCMD") {
            return Ok(false);
        }
        let ocgs: Vec<Ref> = match d.get("OCGs") {
            Some(Object::Ref(r)) => match self.doc.get(*r)?.as_ref() {
                Object::Array(a) => a.iter().filter_map(Object::as_ref).collect(),
                _ => vec![*r],
            },
            Some(Object::Array(a)) => a.iter().filter_map(Object::as_ref).collect(),
            _ => return Ok(false),
        };
        if ocgs.is_empty() {
            return Ok(false);
        }
        let on = ocgs.iter().filter(|r| !self.oc_off.contains(r)).count();
        let visible = match d.name("P").unwrap_or(b"AnyOn") {
            b"AllOn" => on == ocgs.len(),
            b"AnyOff" => on < ocgs.len(),
            b"AllOff" => on == 0,
            _ => on > 0,
        };
        Ok(!visible)
    }

    fn xobject(&mut self, x: &Object, res: Option<&Dict>, frame: &Frame) -> Result<(), Error> {
        let r = x.as_ref();
        let o = self.doc.resolve(x)?;
        let Some(s) = o.as_stream() else { return Ok(()) };
        if let Some(oc) = s.dict.get("OC")
            && self.oc_object_hidden(oc)?
        {
            return Ok(());
        }
        match self.doc.get_key(&s.dict, "Subtype")?.as_ref().and_then(Object::as_name) {
            Some(b"Image") => {
                let is_mask = self.doc.get_key(&s.dict, "ImageMask")?.and_then(|m| m.as_bool()).unwrap_or(false);
                if !is_mask
                    && let Some(r) = r
                    && let Some(cached) = self.images.get(&r).cloned()
                {
                    if let Some(img) = cached {
                        self.draw_image(&img)?;
                    }
                    return Ok(());
                }
                let data = self.doc.stream_data(s)?;
                self.draw_image_data(&s.dict, data, res, if is_mask { None } else { r })
            }
            Some(b"Form") => self.draw_form(r, s, frame),
            _ => Ok(()),
        }
    }

    fn draw_image(&mut self, img: &Arc<Image>) -> Result<(), Error> {
        let m = concat(&[1.0, 0.0, 0.0, -1.0, 0.0, 1.0], &self.gs.ctm);
        if !finite(&m) || invert(&m).is_none() {
            return Ok(());
        }
        let dest = rect_path(&[0.0, 0.0, 1.0, 1.0], &self.gs.ctm);
        self.charge(self.fill_cost(&dest) * 2)?;
        let alpha = self.gs.fill_alpha;
        self.with_blend(alpha, |s| {
            s.b.push_transform(to_t(&m));
            s.b.draw_image(img, Rect::new(0.0, 0.0, 1.0, 1.0), ImageQuality::High);
            s.b.pop_transform();
        })?;
        Ok(())
    }

    fn draw_image_data(&mut self, dict: &Dict, data: crate::filters::Decoded, res: Option<&Dict>, cache: Option<Ref>) -> Result<(), Error> {
        let rgb = self.gs.fill.rgb();
        let decoded = image::decode(self.doc, dict, data, res, [rgb[0], rgb[1], rgb[2], 1.0]);
        let img = match decoded {
            Ok(Ok(Raster { width, height, rgba })) => Image::from_rgba(width, height, &rgba),
            Ok(Err(_)) => {
                // Codec fuera de v1: hueco gris del tamano de la imagen.
                self.skipped += 1;
                let p = rect_path(&[0.0, 0.0, 1.0, 1.0], &self.gs.ctm);
                self.b.fill_path(p, FillRule::NonZero, Color::rgb(0xd8, 0xd8, 0xd8));
                return Ok(());
            }
            Err(Error::Limit(m)) => return Err(Error::Limit(m)),
            Err(e) => {
                if let Some(r) = cache {
                    self.images.insert(r, None);
                }
                return Err(e);
            }
        };
        if let Some(r) = cache {
            self.images.insert(r, img.clone());
        }
        if let Some(img) = img {
            self.draw_image(&img)?;
        }
        Ok(())
    }

    fn draw_form(&mut self, r: Option<Ref>, s: &crate::object::Stream, frame: &Frame) -> Result<(), Error> {
        if self.forms.len() >= self.doc.limits().max_form_depth {
            return Err(Error::Syntax("formularios anidados de mas", 0));
        }
        if r.is_some_and(|r| self.forms.contains(&r)) {
            return Err(Error::Syntax("formulario recursivo", 0));
        }
        let d = &s.dict;
        let matrix = get_matrix(self.doc, d, "Matrix");
        let bbox = get_rect(self.doc, d, "BBox");
        let data = match r.and_then(|r| self.form_data.get(&r)) {
            Some(d) => d.clone(),
            None => {
                let d = Rc::new(self.doc.stream_bytes(s)?);
                if let Some(r) = r
                    && self.form_bytes + d.len() <= MAX_FORM_CACHE
                {
                    self.form_bytes += d.len();
                    self.form_data.insert(r, d.clone());
                }
                d
            }
        };
        let form_res = inherit(self.doc.get_key(d, "Resources")?, frame);
        let key = res_key(d.get("Resources"), r, frame.res_key);
        let group = self.doc.get_key(d, "Group")?.and_then(|g| g.as_dict().cloned());
        let ctm = concat(&matrix, &self.gs.ctm);
        if !finite(&ctm) {
            return Ok(());
        }
        self.save()?;
        self.gs.ctm = ctm;
        if let Some(bb) = bbox {
            let p = rect_path(&bb, &ctm);
            self.clip(p, FillRule::NonZero)?;
        }
        // Grupo de transparencia: la opacidad y la mezcla se aplican al grupo entero.
        let transparency = group.as_ref().is_some_and(|g| g.name("S") == Some(b"Transparency"));
        let group_layer = transparency && (self.gs.fill_alpha < 1.0 || self.gs.blend != BlendMode::Normal);
        if group_layer {
            self.charge_layer(self.gs.clip)?;
        }
        if group_layer && self.push_open(Open::Layer) {
            self.b.push_layer(self.gs.fill_alpha as f32, self.gs.blend, Vec::new());
            self.gs.fill_alpha = 1.0;
            self.gs.stroke_alpha = 1.0;
            self.gs.blend = BlendMode::Normal;
        }
        self.forms.push(r.unwrap_or(Ref::new(u32::MAX, 0)));
        let out = self.run(&data, Frame { resources: form_res, res_key: key, base: ctm, uncolored: frame.uncolored });
        self.forms.pop();
        self.restore();
        out
    }

    /// Sombreado analizado; con referencia, una vez por pagina (un fallo que no es de limites
    /// tambien se recuerda).
    fn shading(&mut self, o: &Object, res: Option<&Dict>) -> Result<Option<Rc<Shading>>, Error> {
        let r = o.as_ref();
        if let Some(c) = r.and_then(|r| self.shadings.get(&r)) {
            return Ok(c.clone());
        }
        let sh = match Shading::parse(self.doc, o, res) {
            Ok(sh) => Some(Rc::new(sh)),
            Err(Error::Limit(m)) => return Err(Error::Limit(m)),
            Err(e) => {
                if let Some(r) = r {
                    self.shadings.insert(r, None);
                }
                return Err(e);
            }
        };
        if let Some(r) = r {
            self.shadings.insert(r, sh.clone());
        }
        Ok(sh)
    }

    /// Pinta un sombreado (llevado por `to_dev`) dentro de `area`.
    fn paint_shading(&mut self, sh: &Shading, to_dev: &M, area: Path, eo: bool) -> Result<(), Error> {
        let (polys, points) = match &sh.shade {
            Shade::Polys(p) => (p.iter().map(|q| 2 + q.0.len() as u64).sum(), p.iter().map(|q| q.0.len()).sum()),
            _ => (0, 0),
        };
        self.charge(self.fill_cost(&area) + polys)?;
        // La memoria de los poligonos que se graban (los elementos, en `check_items`).
        self.doc.budget().decoded(points * std::mem::size_of::<Point>())?;
        let rule = if eo { FillRule::EvenOdd } else { FillRule::NonZero };
        let mut pushed = 0;
        if let Some(bb) = &sh.bbox {
            self.b.push_clip_path(rect_path(bb, to_dev), FillRule::NonZero);
            pushed += 1;
        }
        match &sh.shade {
            Shade::Gradient { gradient, clip } => {
                if let Some((cp, eo)) = clip {
                    self.b.push_clip_path(transform_path(cp, to_dev), if *eo { FillRule::EvenOdd } else { FillRule::NonZero });
                    pushed += 1;
                }
                let mut g: Gradient = gradient.clone();
                g.transform = to_t(to_dev);
                if g.transform.is_finite() && g.transform.invert().is_some() {
                    self.b.fill_path(area, rule, Paint::Gradient(Arc::new(g)));
                }
            }
            Shade::Polys(polys) => {
                self.b.push_clip_path(area, rule);
                pushed += 1;
                for (pts, c) in polys {
                    let mut p = Path::new();
                    // Un poco hacia fuera desde el centro para que no queden costuras.
                    let dev: Vec<(f64, f64)> = pts.iter().map(|q| apply(to_dev, q.x as f64, q.y as f64)).collect();
                    let n = dev.len().max(1) as f64;
                    let (cx, cy) = (dev.iter().map(|p| p.0).sum::<f64>() / n, dev.iter().map(|p| p.1).sum::<f64>() / n);
                    for (i, &(x, y)) in dev.iter().enumerate() {
                        let (dx, dy) = (x - cx, y - cy);
                        let l = (dx * dx + dy * dy).sqrt();
                        let k = if l > 1e-9 { (l + 0.4) / l } else { 1.0 };
                        let (px, py) = ((cx + dx * k) as f32, (cy + dy * k) as f32);
                        if i == 0 {
                            p.move_to(px, py);
                        } else {
                            p.line_to(px, py);
                        }
                    }
                    p.close();
                    self.b.fill_path(p, FillRule::NonZero, *c);
                }
            }
            Shade::Image { raster, matrix } => {
                self.b.push_clip_path(area, rule);
                pushed += 1;
                let m = concat(&[1.0, 0.0, 0.0, -1.0, 0.0, 1.0], &concat(matrix, to_dev));
                if let Some(img) = Image::from_rgba(raster.width, raster.height, &raster.rgba)
                    && finite(&m)
                    && invert(&m).is_some()
                {
                    self.b.push_transform(to_t(&m));
                    self.b.draw_image(&img, Rect::new(0.0, 0.0, 1.0, 1.0), ImageQuality::High);
                    self.b.pop_transform();
                }
            }
        }
        for _ in 0..pushed {
            self.b.pop_clip();
        }
        Ok(())
    }

    #[allow(clippy::too_many_arguments)]
    fn paint_pattern(&mut self, pat: &Object, area: Path, rule: FillRule, pc: &PaintColor, alpha: f64, res: Option<&Dict>, frame: &Frame) -> Result<(), Error> {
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
                self.with_blend(alpha, |s| s.paint_shading(&sh, &to_dev, area, rule == FillRule::EvenOdd))??;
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
    fn paint_tiling(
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
        let data = self.doc.stream_bytes(s)?;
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
            self.charge_layer(self.gs.clip.intersect(&area.bounds()))?;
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
                let area: f64 = boxes.iter().map(|(b, k)| *k as f64 * self.area_px(b.translate(dx as f32, dy as f32).intersect(&pb))).sum();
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
/// [`LAYER_WEIGHT`] veces la caja del recorte en que se abren). Los glifos no se copian a las
/// teselas.
fn cell_boxes(items: &[Item], cell: &Rect) -> (u64, Vec<(Rect, u64)>) {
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
        // Un recorte se rasteriza como un relleno; un trazo, con su grosor; una capa, en todo el
        // recorte en que se abre.
        let b = match it {
            Item::PushClipPath(path, _) => Some(path.bounds()),
            Item::PushClipRect(r) | Item::PushClipRoundedRect(r, _) => Some(*r),
            Item::PushLayer { .. } => {
                if !clip.is_empty() && clip.is_finite() {
                    boxes.push((clip, LAYER_WEIGHT as u64));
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
            if !b.is_empty() && b.is_finite() {
                boxes.push((b, if matches!(it, Item::Image { .. }) { 2 } else { 1 }));
            }
        }
    }
    (fixed, boxes)
}

impl Painter<'_> {
    /// Apariencias normales de las anotaciones (12.5.5), salvo las ocultas y las emergentes.
    fn annotations(&mut self, page: &Page) -> Result<(), Error> {
        let Some(annots) = page.dict.get("Annots") else { return Ok(()) };
        let annots = self.doc.resolve(annots)?;
        let Some(list) = annots.as_array() else { return Ok(()) };
        self.gs = GState::new(self.page_ctm);
        for a in list.iter().take(MAX_ANNOTS) {
            match self.annotation(a) {
                Ok(()) => {}
                Err(Error::Limit(m)) => return Err(Error::Limit(m)),
                Err(_) => self.skipped += 1,
            }
        }
        Ok(())
    }

    fn annotation(&mut self, a: &Object) -> Result<(), Error> {
        let doc = self.doc;
        let a = doc.resolve(a)?;
        let Some(d) = a.as_dict() else { return Ok(()) };
        if doc.get_key(d, "Subtype")?.is_some_and(|s| s.is_name("Popup")) {
            return Ok(());
        }
        let flags = doc.get_key(d, "F")?.and_then(|f| f.as_int()).unwrap_or(0);
        if flags & (2 | 32) != 0 {
            return Ok(());
        }
        if let Some(oc) = d.get("OC")
            && self.oc_object_hidden(oc)?
        {
            return Ok(());
        }
        let Some(rect) = get_rect(doc, d, "Rect") else { return Ok(()) };
        let Some(ap) = doc.get_key(d, "AP")? else { return Ok(()) };
        let Some(ap) = ap.as_dict() else { return Ok(()) };
        let Some(n) = ap.get("N") else { return Ok(()) };
        let n_ref = n.as_ref();
        let n = doc.resolve(n)?;
        let (form_ref, form) = match &n {
            Object::Stream(_) => (n_ref, n.clone()),
            Object::Dict(states) => {
                let Some(state) = doc.get_key(d, "AS")?.and_then(|s| s.as_name().map(<[u8]>::to_vec)) else { return Ok(()) };
                let Some(f) = states.get(&String::from_utf8_lossy(&state)) else { return Ok(()) };
                (f.as_ref(), doc.resolve(f)?)
            }
            _ => return Ok(()),
        };
        let Some(s) = form.as_stream() else { return Ok(()) };
        let bbox = get_rect(doc, &s.dict, "BBox").unwrap_or([0.0, 0.0, 1.0, 1.0]);
        let matrix = get_matrix(doc, &s.dict, "Matrix");
        // Caja transformada por la matriz y llevada al rectangulo de la anotacion (12.5.5).
        let pts = [(bbox[0], bbox[1]), (bbox[2], bbox[1]), (bbox[0], bbox[3]), (bbox[2], bbox[3])].map(|(x, y)| apply(&matrix, x, y));
        let (x0, x1) = pts.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.0), b.max(p.0)));
        let (y0, y1) = pts.iter().fold((f64::MAX, f64::MIN), |(a, b), p| (a.min(p.1), b.max(p.1)));
        if x1 - x0 < 1e-9 || y1 - y0 < 1e-9 {
            return Ok(());
        }
        let sx = (rect[2] - rect[0]) / (x1 - x0);
        let sy = (rect[3] - rect[1]) / (y1 - y0);
        let a_m = [sx, 0.0, 0.0, sy, rect[0] - x0 * sx, rect[1] - y0 * sy];
        self.save()?;
        self.gs.ctm = concat(&a_m, &self.page_ctm);
        let base = self.gs.ctm;
        let r = self.draw_form(form_ref, s, &Frame { resources: None, res_key: None, base, uncolored: false });
        self.restore();
        r
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn inherited_resources_are_shared() {
        let mut d = Dict::default();
        d.0.push((b"Junk".to_vec(), Object::Array(vec![Object::Int(0); 1000])));
        let frame = Frame { resources: Some(Rc::new(d)), res_key: Some(ResKey::Page), base: IDENTITY, uncolored: false };
        // Sin recursos propios, los mismos (no una copia).
        let inherited = inherit(None, &frame).unwrap();
        assert!(Rc::ptr_eq(&inherited, frame.resources.as_ref().unwrap()));
        // Con los suyos, esos.
        let own = inherit(Some(Object::Dict(Dict::default())), &frame).unwrap();
        assert!(own.0.is_empty());
        assert!(inherit(Some(Object::Null), &frame).is_none());
    }
}
