//! Lector de fuentes OpenType (TrueType y CFF/CFF2), colecciones y WOFF/WOFF2.

pub mod cff;
pub mod cmap;
pub mod colr;
pub mod glyf;
pub mod gpos;
pub mod gsub;
pub mod kern;
pub mod layout;
pub mod name;
pub mod reader;
pub mod var;
pub mod woff;

use reader::*;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

pub use reader::Tag;

/// Numero maximo de tablas aceptadas en un directorio.
const MAX_TABLES: u16 = 512;
/// Numero maximo de caras en una coleccion.
pub const MAX_COLLECTION_FACES: u32 = 256;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FontError {
    /// Los datos no tienen una firma reconocida.
    UnknownFormat,
    /// Estructura truncada o incoherente.
    Malformed,
    /// Indice de cara fuera de la coleccion.
    BadIndex,
    /// Falta una tabla imprescindible.
    MissingTable(Tag),
    /// WOFF/WOFF2 sin descompresor disponible o descompresion fallida.
    Decompression,
    /// Excede un limite de seguridad.
    TooLarge,
}

impl core::fmt::Display for FontError {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "{self:?}")
    }
}

/// Receptor de contornos en unidades de fuente (y hacia arriba).
pub trait OutlineSink {
    fn move_to(&mut self, x: f32, y: f32);
    fn line_to(&mut self, x: f32, y: f32);
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32);
    fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32);
    fn close(&mut self);
}

/// Caja de un glifo en unidades de fuente.
#[derive(Debug, Clone, Copy, PartialEq, Default)]
pub struct BBox {
    pub x_min: f32,
    pub y_min: f32,
    pub x_max: f32,
    pub y_max: f32,
}

/// Sumidero que solo calcula la caja (puntos de control incluidos).
#[derive(Default)]
pub struct BBoxSink {
    pub bbox: Option<BBox>,
    pub segments: usize,
}

impl BBoxSink {
    fn add(&mut self, x: f32, y: f32) {
        match &mut self.bbox {
            None => self.bbox = Some(BBox { x_min: x, y_min: y, x_max: x, y_max: y }),
            Some(b) => {
                b.x_min = b.x_min.min(x);
                b.y_min = b.y_min.min(y);
                b.x_max = b.x_max.max(x);
                b.y_max = b.y_max.max(y);
            }
        }
    }
}

impl OutlineSink for BBoxSink {
    fn move_to(&mut self, x: f32, y: f32) {
        self.add(x, y);
    }
    fn line_to(&mut self, x: f32, y: f32) {
        self.segments += 1;
        self.add(x, y);
    }
    fn quad_to(&mut self, x1: f32, y1: f32, x: f32, y: f32) {
        self.segments += 1;
        self.add(x1, y1);
        self.add(x, y);
    }
    fn cubic_to(&mut self, x1: f32, y1: f32, x2: f32, y2: f32, x: f32, y: f32) {
        self.segments += 1;
        self.add(x1, y1);
        self.add(x2, y2);
        self.add(x, y);
    }
    fn close(&mut self) {}
}

#[derive(Debug, Clone, Copy)]
pub(crate) struct TableRec {
    tag: Tag,
    off: u32,
    len: u32,
}

/// Bytes de un archivo de fuente, compartidos entre sus caras. Pueden ser memoria propia o una
/// vista del archivo mapeada por quien sirve las fuentes.
#[derive(Clone)]
pub struct FontBytes(Arc<dyn AsRef<[u8]> + Send + Sync>);

impl FontBytes {
    pub fn new(bytes: impl AsRef<[u8]> + Send + Sync + 'static) -> FontBytes {
        FontBytes(Arc::new(bytes))
    }
}

impl std::ops::Deref for FontBytes {
    type Target = [u8];
    fn deref(&self) -> &[u8] {
        (*self.0).as_ref()
    }
}

impl From<Vec<u8>> for FontBytes {
    fn from(v: Vec<u8>) -> FontBytes {
        FontBytes::new(v.into_boxed_slice())
    }
}

/// Metricas generales en unidades de fuente.
#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct FontMetrics {
    pub units_per_em: u16,
    /// Positivo hacia arriba.
    pub ascent: f32,
    /// Positivo hacia abajo.
    pub descent: f32,
    pub line_gap: f32,
    pub x_height: f32,
    pub cap_height: f32,
    pub underline_position: f32,
    pub underline_thickness: f32,
    pub strikeout_position: f32,
    pub strikeout_thickness: f32,
}

/// Eje de variacion (fvar).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct Axis {
    pub tag: Tag,
    pub min: f32,
    pub default: f32,
    pub max: f32,
    pub hidden: bool,
}

/// Datos de estilo declarados por la fuente (OS/2, head, fvar).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FaceStyle {
    pub weight: f32,
    /// Anchura en porcentaje CSS (50..200).
    pub stretch: f32,
    pub italic: bool,
    pub oblique: bool,
    pub monospace: bool,
}

static NEXT_KEY: AtomicU64 = AtomicU64::new(1);

/// Genera una clave de fuente unica dentro del proceso.
pub fn fresh_key() -> u64 {
    NEXT_KEY.fetch_add(1, Ordering::Relaxed) << 16
}

/// Una cara de fuente abierta, posiblemente con coordenadas de variacion.
/// Es barata de clonar: comparte los bytes.
#[derive(Clone)]
pub struct Font {
    data: FontBytes,
    tables: Arc<[TableRec]>,
    key: u64,
    base_key: u64,
    pub(crate) upem: u16,
    pub(crate) num_glyphs: u16,
    pub(crate) loca_long: bool,
    num_hmetrics: u16,
    num_vmetrics: u16,
    metrics: FontMetrics,
    style: FaceStyle,
    cmap: Option<cmap::Cmap>,
    cff: Option<Arc<cff::Cff>>,
    axes: Arc<[Axis]>,
    /// Coordenadas normalizadas (tras avar), una por eje; vacio = instancia por defecto.
    coords: Arc<[f32]>,
}

impl core::fmt::Debug for Font {
    fn fmt(&self, f: &mut core::fmt::Formatter<'_>) -> core::fmt::Result {
        write!(f, "Font(key={:#x}, glyphs={})", self.key, self.num_glyphs)
    }
}

/// Numero de caras en un archivo (1 si no es coleccion).
pub fn face_count(data: &[u8]) -> u32 {
    match tag_at(data, 0) {
        Some(Tag(t)) if &t == b"ttcf" => u32_at(data, 8).unwrap_or(0).min(MAX_COLLECTION_FACES),
        Some(_) => 1,
        None => 0,
    }
}

/// Devuelve el desplazamiento del directorio de tablas de la cara `index`.
pub(crate) fn face_offset(data: &[u8], index: u32) -> Result<usize, FontError> {
    let sig = tag_at(data, 0).ok_or(FontError::Malformed)?;
    match &sig.0 {
        b"ttcf" => {
            let n = u32_at(data, 8).ok_or(FontError::Malformed)?;
            if index >= n || index >= MAX_COLLECTION_FACES {
                return Err(FontError::BadIndex);
            }
            Ok(u32_at(data, 12 + 4 * index as usize).ok_or(FontError::Malformed)? as usize)
        }
        [0, 1, 0, 0] | b"OTTO" | b"true" => {
            if index != 0 {
                return Err(FontError::BadIndex);
            }
            Ok(0)
        }
        _ => Err(FontError::UnknownFormat),
    }
}

/// Lee el directorio de tablas de una cara.
pub(crate) fn read_directory(data: &[u8], off: usize) -> Result<Vec<TableRec>, FontError> {
    let n = u16_at(data, off + 4).ok_or(FontError::Malformed)?;
    if n > MAX_TABLES {
        return Err(FontError::TooLarge);
    }
    let mut v = Vec::with_capacity(n as usize);
    for i in 0..n as usize {
        let r = off + 12 + i * 16;
        let tag = tag_at(data, r).ok_or(FontError::Malformed)?;
        let toff = u32_at(data, r + 8).ok_or(FontError::Malformed)?;
        let tlen = u32_at(data, r + 12).ok_or(FontError::Malformed)?;
        // Tablas fuera de rango se descartan, no invalidan la fuente entera.
        if (toff as u64 + tlen as u64) <= data.len() as u64 {
            v.push(TableRec { tag, off: toff, len: tlen });
        }
    }
    v.sort_by_key(|t| t.tag);
    Ok(v)
}

pub(crate) fn find_table<'a>(data: &'a [u8], tables: &[TableRec], tag: Tag) -> Option<&'a [u8]> {
    let i = tables.binary_search_by_key(&tag, |t| t.tag).ok()?;
    let t = tables[i];
    slice(data, t.off as usize, t.len as usize)
}

impl Font {
    /// Abre la cara `index` de unos bytes TrueType/OpenType/TTC. WOFF y WOFF2 se descomprimen.
    pub fn from_bytes(bytes: Vec<u8>, index: u32) -> Result<Font, FontError> {
        let bytes = match tag_at(&bytes, 0) {
            Some(Tag(t)) if &t == b"wOFF" || &t == b"wOF2" => woff::decode(&bytes)?,
            _ => bytes,
        };
        Font::from_data(FontBytes::from(bytes), index)
    }

    /// Abre la cara `index` de unos bytes compartidos (sin WOFF).
    pub fn from_data(data: FontBytes, index: u32) -> Result<Font, FontError> {
        let off = face_offset(&data, index)?;
        let tables: Arc<[TableRec]> = read_directory(&data, off)?.into();
        let d = &*data;
        let t = |tag: &[u8; 4]| find_table(d, &tables, Tag(*tag));
        let head = t(b"head").ok_or(FontError::MissingTable(Tag(*b"head")))?;
        let upem = u16_at(head, 18).ok_or(FontError::Malformed)?;
        if !(16..=16384).contains(&upem) {
            return Err(FontError::Malformed);
        }
        let mac_style = u16_at(head, 44).unwrap_or(0);
        let loca_long = i16_at(head, 50).unwrap_or(0) != 0;
        let maxp = t(b"maxp").ok_or(FontError::MissingTable(Tag(*b"maxp")))?;
        let num_glyphs = u16_at(maxp, 4).ok_or(FontError::Malformed)?;
        let hhea = t(b"hhea");
        let (h_asc, h_desc, h_gap, num_hmetrics) = match hhea {
            Some(h) => (
                i16_at(h, 4).unwrap_or(0) as f32,
                i16_at(h, 6).unwrap_or(0) as f32,
                i16_at(h, 8).unwrap_or(0) as f32,
                u16_at(h, 34).unwrap_or(0),
            ),
            None => (upem as f32 * 0.8, -(upem as f32) * 0.2, 0.0, 0),
        };
        let num_vmetrics = t(b"vhea").and_then(|v| u16_at(v, 34)).unwrap_or(0);
        let os2 = t(b"OS/2");
        let post = t(b"post");
        let mut m = FontMetrics { units_per_em: upem, ..Default::default() };
        let mut style = FaceStyle {
            weight: if mac_style & 1 != 0 { 700.0 } else { 400.0 },
            stretch: 100.0,
            italic: mac_style & 2 != 0,
            oblique: false,
            monospace: post.and_then(|p| u32_at(p, 12)).unwrap_or(0) != 0,
        };
        let hhea_total = h_asc - h_desc + h_gap;
        if let Some(o) = os2 {
            let typo_asc = i16_at(o, 68).unwrap_or(0) as f32;
            let typo_desc = i16_at(o, 70).unwrap_or(0) as f32;
            let typo_gap = i16_at(o, 72).unwrap_or(0) as f32;
            let win_asc = u16_at(o, 74).unwrap_or(0) as f32;
            let win_desc = u16_at(o, 76).unwrap_or(0) as f32;
            let fs_sel = u16_at(o, 62).unwrap_or(0);
            if fs_sel & (1 << 7) != 0 && typo_asc - typo_desc > 0.0 {
                m.ascent = typo_asc;
                m.descent = -typo_desc;
                m.line_gap = typo_gap.max(0.0);
            } else if win_asc + win_desc > 0.0 {
                m.ascent = win_asc;
                m.descent = win_desc;
                m.line_gap = (hhea_total - (win_asc + win_desc)).max(0.0);
            } else {
                m.ascent = h_asc;
                m.descent = -h_desc;
                m.line_gap = h_gap.max(0.0);
            }
            let version = u16_at(o, 0).unwrap_or(0);
            if version >= 2 {
                m.x_height = i16_at(o, 86).unwrap_or(0) as f32;
                m.cap_height = i16_at(o, 88).unwrap_or(0) as f32;
            }
            m.strikeout_thickness = i16_at(o, 26).unwrap_or(0) as f32;
            m.strikeout_position = i16_at(o, 28).unwrap_or(0) as f32;
            let w = u16_at(o, 4).unwrap_or(400);
            if (1..=1000).contains(&w) {
                style.weight = w as f32;
            }
            style.stretch = match u16_at(o, 6).unwrap_or(5) {
                1 => 50.0,
                2 => 62.5,
                3 => 75.0,
                4 => 87.5,
                6 => 112.5,
                7 => 125.0,
                8 => 150.0,
                9 => 200.0,
                _ => 100.0,
            };
            style.italic = fs_sel & 1 != 0;
            style.oblique = fs_sel & (1 << 9) != 0;
            if style.oblique {
                style.italic = false;
            }
        } else {
            m.ascent = h_asc;
            m.descent = -h_desc;
            m.line_gap = h_gap.max(0.0);
        }
        if let Some(p) = post {
            m.underline_position = i16_at(p, 8).unwrap_or(0) as f32;
            m.underline_thickness = i16_at(p, 10).unwrap_or(0) as f32;
        }
        let u = upem as f32;
        if m.underline_thickness <= 0.0 {
            m.underline_thickness = u / 14.0;
        }
        if m.underline_position == 0.0 {
            m.underline_position = -u / 10.0;
        }
        if m.strikeout_thickness <= 0.0 {
            m.strikeout_thickness = m.underline_thickness;
        }
        if m.x_height <= 0.0 {
            m.x_height = u * 0.5;
        }
        if m.cap_height <= 0.0 {
            m.cap_height = u * 0.7;
        }
        if m.strikeout_position <= 0.0 {
            m.strikeout_position = m.x_height / 2.0;
        }
        let cmap = tables
            .binary_search_by_key(&Tag(*b"cmap"), |t| t.tag)
            .ok()
            .and_then(|i| cmap::Cmap::parse(d, tables[i].off as usize, tables[i].len as usize));
        let cff = if let Some(c) = t(b"CFF2") {
            cff::Cff::parse(c, true).map(Arc::new)
        } else if let Some(c) = t(b"CFF ") {
            cff::Cff::parse(c, false).map(Arc::new)
        } else {
            None
        };
        let axes: Arc<[Axis]> = t(b"fvar").map(var::parse_axes).unwrap_or_default().into();
        let key = fresh_key();
        Ok(Font {
            data,
            tables,
            key,
            base_key: key,
            upem,
            num_glyphs,
            loca_long,
            num_hmetrics,
            num_vmetrics,
            metrics: m,
            style,
            cmap,
            cff,
            axes,
            coords: Arc::from(Vec::new()),
        })
    }

    /// Bytes de una tabla.
    pub fn table(&self, tag: Tag) -> Option<&[u8]> {
        find_table(&self.data, &self.tables, tag)
    }
    pub(crate) fn t(&self, tag: &[u8; 4]) -> Option<&[u8]> {
        self.table(Tag(*tag))
    }
    pub fn has_table(&self, tag: Tag) -> bool {
        self.table(tag).is_some()
    }
    /// Etiquetas de todas las tablas presentes.
    pub fn table_tags(&self) -> Vec<Tag> {
        self.tables.iter().map(|t| t.tag).collect()
    }
    /// Clave estable dentro del proceso; distinta por instancia de variacion.
    pub fn key(&self) -> u64 {
        self.key
    }
    /// Fija la clave (p. ej. una asignada por la base de fuentes para cruzar procesos).
    pub fn with_key(mut self, key: u64) -> Font {
        self.base_key = key;
        self.key = mix_key(key, &self.coords);
        self
    }
    /// Bytes de todo el archivo (compartidos).
    pub fn data(&self) -> &FontBytes {
        &self.data
    }
    /// Memoria propia de los datos de la fuente.
    pub fn data_bytes(&self) -> usize {
        self.data.len()
    }
    pub fn units_per_em(&self) -> u16 {
        self.upem
    }
    pub fn num_glyphs(&self) -> u16 {
        self.num_glyphs
    }
    pub fn metrics(&self) -> FontMetrics {
        self.metrics
    }
    pub fn style(&self) -> FaceStyle {
        let mut s = self.style;
        if let Some(w) = self.axis_value(Tag(*b"wght")) {
            s.weight = w;
        }
        if let Some(w) = self.axis_value(Tag(*b"wdth")) {
            s.stretch = w;
        }
        s
    }
    pub fn is_cff(&self) -> bool {
        self.cff.is_some()
    }
    pub fn is_variable(&self) -> bool {
        !self.axes.is_empty()
    }
    pub fn axes(&self) -> &[Axis] {
        &self.axes
    }
    /// Coordenadas normalizadas actuales.
    pub fn coords(&self) -> &[f32] {
        &self.coords
    }
    pub(crate) fn has_coords(&self) -> bool {
        self.coords.iter().any(|&c| c != 0.0)
    }
    /// Valor de usuario de un eje en esta instancia (aproximado tras avar).
    pub fn axis_value(&self, tag: Tag) -> Option<f32> {
        let i = self.axes.iter().position(|a| a.tag == tag)?;
        let a = self.axes[i];
        let c = self.coords.get(i).copied().unwrap_or(0.0);
        let c = var::avar_inverse(self.t(b"avar"), i, c);
        Some(if c < 0.0 { a.default + c * (a.default - a.min) } else { a.default + c * (a.max - a.default) })
    }

    /// Crea una instancia con los valores de usuario dados (ejes ausentes quedan por defecto).
    pub fn with_variations(&self, values: &[(Tag, f32)]) -> Font {
        if self.axes.is_empty() {
            return self.clone();
        }
        let avar = self.t(b"avar");
        let mut coords = Vec::with_capacity(self.axes.len());
        for (i, a) in self.axes.iter().enumerate() {
            let v = values.iter().rev().find(|(t, _)| *t == a.tag).map(|x| x.1).unwrap_or(a.default);
            let v = if v.is_finite() { v.clamp(a.min, a.max) } else { a.default };
            let n = if v < a.default {
                if a.default > a.min { (v - a.default) / (a.default - a.min) } else { 0.0 }
            } else if v > a.default {
                if a.max > a.default { (v - a.default) / (a.max - a.default) } else { 0.0 }
            } else {
                0.0
            };
            let n = var::avar_map(avar, i, n);
            coords.push((n * 16384.0).round() / 16384.0);
        }
        let mut f = self.clone();
        f.key = mix_key(self.base_key, &coords);
        f.coords = coords.into();
        f
    }

    /// Glifo de un caracter (0 = .notdef).
    pub fn glyph_index(&self, c: char) -> u16 {
        match &self.cmap {
            Some(cm) => cm.map(&self.data, c as u32),
            None => 0,
        }
    }
    /// Glifo para un caracter con selector de variacion (cmap 14).
    pub fn glyph_variant(&self, c: char, selector: char) -> Option<u16> {
        let cm = self.cmap.as_ref()?;
        match cm.variant(&self.data, c as u32, selector as u32)? {
            cmap::Variant::Default => Some(cm.map(&self.data, c as u32)).filter(|&g| g != 0),
            cmap::Variant::Glyph(g) => Some(g),
        }
    }
    pub fn has_char(&self, c: char) -> bool {
        self.glyph_index(c) != 0
    }
    /// Recorre todos los caracteres mapeados (limitado por seguridad).
    pub fn for_each_char(&self, f: &mut dyn FnMut(u32, u16)) {
        if let Some(cm) = &self.cmap {
            cm.for_each(&self.data, f);
        }
    }

    /// Avance horizontal en unidades de fuente (con HVAR o gvar si hay variaciones).
    pub fn advance(&self, gid: u16) -> f32 {
        let base = self.hmtx(gid).0 as f32;
        if !self.has_coords() {
            return base;
        }
        if let Some(h) = self.t(b"HVAR")
            && let Some(d) = var::hvar_advance_delta(h, gid, &self.coords)
        {
            return base + d;
        }
        if self.cff.is_none()
            && let Some(ph) = glyf::phantom_points(self, gid)
        {
            return ph[1].0 - ph[0].0;
        }
        base
    }
    /// Avance vertical (vmtx) si existe.
    pub fn vertical_advance(&self, gid: u16) -> Option<f32> {
        let v = self.t(b"vmtx")?;
        let n = self.num_vmetrics;
        if n == 0 {
            return None;
        }
        let i = gid.min(n - 1) as usize;
        u16_at(v, i * 4).map(|a| a as f32)
    }
    /// (avance, lsb) de hmtx sin variaciones.
    pub fn hmtx(&self, gid: u16) -> (u16, i16) {
        let Some(h) = self.t(b"hmtx") else { return (self.upem / 2, 0) };
        let n = self.num_hmetrics;
        if n == 0 {
            return (self.upem / 2, 0);
        }
        if gid < n {
            let o = gid as usize * 4;
            (u16_at(h, o).unwrap_or(0), i16_at(h, o + 2).unwrap_or(0))
        } else {
            let adv = u16_at(h, (n as usize - 1) * 4).unwrap_or(0);
            let o = n as usize * 4 + (gid - n) as usize * 2;
            (adv, i16_at(h, o).unwrap_or(0))
        }
    }

    /// Emite el contorno del glifo. Devuelve false si el glifo no existe o esta danado.
    pub fn outline(&self, gid: u16, sink: &mut dyn OutlineSink) -> bool {
        if gid >= self.num_glyphs {
            return false;
        }
        if let Some(c) = &self.cff {
            return c.outline(self, gid, sink);
        }
        glyf::outline(self, gid, sink)
    }
    /// Caja del contorno en unidades de fuente.
    pub fn glyph_bbox(&self, gid: u16) -> Option<BBox> {
        let mut s = BBoxSink::default();
        if !self.outline(gid, &mut s) {
            return None;
        }
        s.bbox
    }

    /// Nombres de la cara (tabla name).
    pub fn names(&self) -> name::Names {
        self.t(b"name").map(name::parse).unwrap_or_default()
    }

    /// True si la fuente tiene glifos de color COLR.
    pub fn has_color_glyphs(&self) -> bool {
        self.t(b"COLR").is_some() && self.t(b"CPAL").is_some()
    }
    /// True si el glifo tiene representacion en color.
    pub fn is_color_glyph(&self, gid: u16) -> bool {
        match (self.t(b"COLR"), self.t(b"CPAL")) {
            (Some(c), Some(_)) => colr::has_glyph(c, gid),
            _ => false,
        }
    }
    /// Pinta un glifo de color. Devuelve false si no hay representacion en color.
    pub fn paint_color_glyph(&self, gid: u16, palette: u16, fg: [f32; 4], painter: &mut dyn colr::ColorPainter) -> bool {
        colr::paint(self, gid, palette, fg, painter)
    }
}

fn mix_key(base: u64, coords: &[f32]) -> u64 {
    let mut h = base ^ 0x9E37_79B9_7F4A_7C15;
    for c in coords {
        h ^= (c * 16384.0) as i32 as u32 as u64;
        h = h.wrapping_mul(0x100_0000_01B3).rotate_left(17);
    }
    if coords.iter().all(|&c| c == 0.0) { base } else { (h & !0xFFFF) | (base & 0xFFFF) | 1 }
}
