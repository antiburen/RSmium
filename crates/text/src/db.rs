//! Base de fuentes: indice de caras (leyendo solo las tablas de nombres y estilo),
//! carga bajo demanda con presupuesto en bytes, seleccion CSS Fonts y fallback por caracter.
//!
//! El acceso a los bytes pasa por [`FontSource`], que el integrador puede servir por IPC
//! (el renderer no tiene disco). [`DirSource`] lee de un directorio local.

use crate::font::reader::*;
use crate::font::{self, Font, FontBytes, Tag, name};
use crate::glyph::Synthesis;
use crate::system::{self, SystemFace};
use crate::unicode::{self, Script};
use std::collections::HashMap;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};

/// Maximo de archivos indexados.
pub const MAX_FILES: usize = 8192;
/// Tamano maximo de tabla leida al indexar.
const MAX_INDEX_TABLE: usize = 1 << 20;
/// Tamano maximo de un archivo de fuente.
pub const MAX_FONT_FILE: u64 = 256 << 20;
/// Entradas maximas en la cache de fallback.
const MAX_FALLBACK_CACHE: usize = 16384;
/// Fuentes cargadas como maximo por una busqueda de fallback.
const MAX_FALLBACK_LOADS: usize = 24;

/// Origen de bytes de fuentes.
pub trait FontSource: Send + Sync {
    /// Numero de archivos disponibles.
    fn file_count(&self) -> u32;
    /// Lee un rango (para indexar). Puede devolver menos bytes al final del archivo.
    fn read(&self, file: u32, offset: u64, len: usize) -> Option<Vec<u8>>;
    /// Carga el archivo completo.
    fn load(&self, file: u32) -> Option<FontBytes>;
    /// Nombre descriptivo (solo diagnostico).
    fn file_name(&self, _file: u32) -> String {
        String::new()
    }
    /// Los archivos llegan como vistas de solo lectura de los archivos del sistema, compartidas
    /// con otros procesos: no cuestan memoria privada, asi que no cuentan para el presupuesto ni
    /// se expulsan. Volver a pedirlos solo costaria viajes (y cupo) por IPC.
    fn mapped(&self) -> bool {
        false
    }
}

/// Fuente de bytes en un directorio local (proceso con disco).
pub struct DirSource {
    files: Vec<PathBuf>,
}

impl DirSource {
    /// Lista los .ttf, .otf, .ttc, .otc, .woff y .woff2 de un directorio.
    pub fn new(dir: &Path) -> DirSource {
        let mut files = Vec::new();
        if let Ok(rd) = std::fs::read_dir(dir) {
            for e in rd.flatten() {
                let p = e.path();
                let ext = p.extension().and_then(|e| e.to_str()).unwrap_or("").to_ascii_lowercase();
                if matches!(ext.as_str(), "ttf" | "otf" | "ttc" | "otc") {
                    files.push(p);
                }
                if files.len() >= MAX_FILES {
                    break;
                }
            }
        }
        files.sort();
        DirSource { files }
    }
    /// Directorio de fuentes del sistema (Windows: %WINDIR%\Fonts).
    pub fn system() -> DirSource {
        let win = std::env::var_os("WINDIR").map(PathBuf::from).unwrap_or_else(|| PathBuf::from("C:\\Windows"));
        DirSource::new(&win.join("Fonts"))
    }
    pub fn path(&self, file: u32) -> Option<&Path> {
        self.files.get(file as usize).map(|p| p.as_path())
    }
}

impl FontSource for DirSource {
    fn file_count(&self) -> u32 {
        self.files.len() as u32
    }
    fn read(&self, file: u32, offset: u64, len: usize) -> Option<Vec<u8>> {
        use std::io::{Read, Seek, SeekFrom};
        let mut f = std::fs::File::open(self.files.get(file as usize)?).ok()?;
        f.seek(SeekFrom::Start(offset)).ok()?;
        let mut v = Vec::with_capacity(len.min(1 << 20));
        f.take(len as u64).read_to_end(&mut v).ok()?;
        Some(v)
    }
    fn load(&self, file: u32) -> Option<FontBytes> {
        let p = self.files.get(file as usize)?;
        if std::fs::metadata(p).ok()?.len() > MAX_FONT_FILE {
            return None;
        }
        std::fs::read(p).ok().map(FontBytes::from)
    }
    fn file_name(&self, file: u32) -> String {
        self.files.get(file as usize).and_then(|p| p.file_name()).map(|s| s.to_string_lossy().into_owned()).unwrap_or_default()
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Default)]
pub enum FontStyle {
    #[default]
    Normal,
    Italic,
    Oblique,
}

/// Descripcion de una cara indexada.
#[derive(Debug, Clone, PartialEq)]
pub struct FaceInfo {
    pub file: u32,
    pub index: u32,
    pub family: String,
    /// Todas las familias (tipografica, heredada, localizadas).
    pub families: Vec<String>,
    pub full_name: String,
    pub postscript_name: String,
    pub weight: (f32, f32),
    pub stretch: (f32, f32),
    pub style: FontStyle,
    pub monospace: bool,
    pub color: bool,
    pub variable: bool,
    /// Bits ulUnicodeRange de OS/2.
    pub unicode_ranges: [u32; 4],
    /// Cara del sistema, que se elige como lo hace Chrome en Windows; `None` en las de una pagina.
    pub system: Option<SystemFace>,
}

/// Familia pedida por CSS.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub enum FamilyName {
    Named(String),
    /// La de quien no pide ninguna (o ninguna que este): depende del idioma.
    Standard,
    Serif,
    SansSerif,
    Monospace,
    Cursive,
    Fantasy,
    SystemUi,
    Emoji,
    Math,
    UiSerif,
    UiSansSerif,
    UiMonospace,
}

impl FamilyName {
    /// Interpreta un nombre de familia CSS (las genericas sin comillas).
    pub fn parse(s: &str) -> FamilyName {
        match s.trim().to_ascii_lowercase().as_str() {
            "-webkit-standard" => FamilyName::Standard,
            "serif" => FamilyName::Serif,
            "sans-serif" => FamilyName::SansSerif,
            "monospace" => FamilyName::Monospace,
            "cursive" => FamilyName::Cursive,
            "fantasy" => FamilyName::Fantasy,
            // «-apple-system», «BlinkMacSystemFont» y «emoji» no son genericas en Chrome para
            // Windows: son nombres que no estan.
            "system-ui" => FamilyName::SystemUi,
            "math" => FamilyName::Math,
            "ui-serif" => FamilyName::UiSerif,
            "ui-sans-serif" => FamilyName::UiSansSerif,
            "ui-monospace" => FamilyName::UiMonospace,
            _ => FamilyName::Named(s.trim().trim_matches(|c| c == '"' || c == '\'').to_string()),
        }
    }
    /// Familias reales de la generica para un idioma: Chrome para Windows tiene fuentes por
    /// escritura (arabe, devanagari, japones, chino, coreano, cirilico, griego) que cambian algunas
    /// genericas. Medido contra Chrome; lo que no cambia es [`FamilyName::windows_families`].
    pub fn windows_families_for(&self, lang: Option<&str>) -> &'static [&'static str] {
        use FamilyName::{Cursive, Monospace, SansSerif, Serif, Standard};
        let lang = lang.unwrap_or("").to_ascii_lowercase();
        let primary = lang.split(['-', '_']).next().unwrap_or("");
        let cjk = matches!(self, Standard | Serif | SansSerif | Monospace | Cursive);
        let text = matches!(self, Standard | Serif | SansSerif);
        match primary {
            "zh" | "yue" if cjk && traditional_han(&lang) => &["Microsoft JhengHei", "PMingLiU"],
            "zh" => match self {
                Standard | SansSerif | Cursive => &["Microsoft YaHei"],
                Serif => &["SimSun"],
                Monospace => &["NSimSun"],
                _ => self.windows_families(),
            },
            "ko" if cjk => &["Malgun Gothic", "Gulim"],
            "ja" if text => &["Meiryo", "Yu Gothic"],
            "ja" if *self == Monospace => &["MS Gothic"],
            "hi" | "mr" | "ne" if text => &["Nirmala UI"],
            "ar" | "fa" | "syr" if *self == SansSerif => &["Segoe UI"],
            "ur" if text => &["Segoe UI"],
            "ar" | "fa" | "syr" | "ur" | "ru" | "uk" | "be" | "bg" | "mk" | "sr" | "kk" | "ky" | "tg" | "mn" | "el" if *self == Monospace => &["Courier New"],
            _ => self.windows_families(),
        }
    }

    /// Familias reales equivalentes en Chrome para Windows.
    pub fn windows_families(&self) -> &'static [&'static str] {
        match self {
            FamilyName::Named(_) => &[],
            FamilyName::Standard | FamilyName::Serif => &["Times New Roman"],
            FamilyName::SansSerif => &["Arial"],
            FamilyName::SystemUi => &["Segoe UI"],
            FamilyName::Monospace => &["Consolas", "Courier New"],
            FamilyName::Cursive => &["Comic Sans MS"],
            FamilyName::Fantasy => &["Impact"],
            // Chrome no tiene estas genericas en Windows.
            FamilyName::UiSerif | FamilyName::UiSansSerif | FamilyName::UiMonospace | FamilyName::Emoji => &[],
            FamilyName::Math => &["Cambria Math", "Cambria"],
        }
    }
}

/// Peticion de estilo (CSS font-weight, font-stretch en %, font-style).
#[derive(Debug, Clone, Copy, PartialEq)]
pub struct FontQuery {
    pub weight: f32,
    pub stretch: f32,
    pub style: FontStyle,
}

impl Default for FontQuery {
    fn default() -> Self {
        FontQuery { weight: 400.0, stretch: 100.0, style: FontStyle::Normal }
    }
}

impl FontQuery {
    fn cache_key(&self) -> u32 {
        ((self.weight as u32).min(1000) << 12) | ((self.stretch as u32).min(1000) << 2) | self.style as u32
    }
}

/// Lee solo directorio y tablas pequenas de una cara.
fn index_face(src: &dyn FontSource, file: u32, face_off: u64, index: u32, out: &mut Vec<FaceInfo>) -> Option<()> {
    let hdr = src.read(file, face_off, 12)?;
    let n = u16_at(&hdr, 4)? as usize;
    if n > 512 {
        return None;
    }
    let dir = src.read(file, face_off + 12, n * 16)?;
    let find = |tag: &[u8; 4], max: usize| -> Option<Vec<u8>> {
        for i in 0..n {
            let r = i * 16;
            if tag_at(&dir, r)?.0 == *tag {
                let off = u32_at(&dir, r + 8)? as u64;
                let len = (u32_at(&dir, r + 12)? as usize).min(max);
                return src.read(file, off, len);
            }
        }
        None
    };
    let name_t = find(b"name", MAX_INDEX_TABLE)?;
    let names = name::parse(&name_t);
    if names.family.is_empty() {
        return None;
    }
    let os2 = find(b"OS/2", 128);
    let head = find(b"head", 64);
    let post = find(b"post", 32);
    let fvar = find(b"fvar", 4096);
    let has_colr = find(b"COLR", 4).is_some() && find(b"CPAL", 4).is_some();
    let mac = head.as_ref().and_then(|h| u16_at(h, 44)).unwrap_or(0);
    let mut weight = if mac & 1 != 0 { 700.0 } else { 400.0 };
    let mut stretch = 100.0;
    let mut style = if mac & 2 != 0 { FontStyle::Italic } else { FontStyle::Normal };
    let mut ranges = [0u32; 4];
    if let Some(o) = &os2 {
        if let Some(w) = u16_at(o, 4).filter(|w| (1..=1000).contains(w)) {
            weight = w as f32;
        }
        stretch = match u16_at(o, 6).unwrap_or(5) {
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
        let fs = u16_at(o, 62).unwrap_or(0);
        style = if fs & (1 << 9) != 0 {
            FontStyle::Oblique
        } else if fs & 1 != 0 {
            FontStyle::Italic
        } else {
            FontStyle::Normal
        };
        for (k, r) in ranges.iter_mut().enumerate() {
            *r = u32_at(o, 42 + k * 4).unwrap_or(0);
        }
    }
    let mut wr = (weight, weight);
    let mut sr = (stretch, stretch);
    let mut variable = false;
    if let Some(fv) = &fvar {
        for a in font::var::parse_axes(fv) {
            variable = true;
            if a.tag == Tag(*b"wght") {
                wr = (a.min.clamp(1.0, 1000.0), a.max.clamp(1.0, 1000.0));
            } else if a.tag == Tag(*b"wdth") {
                sr = (a.min.clamp(25.0, 400.0), a.max.clamp(25.0, 400.0));
            }
        }
    }
    let lower_fam = names.family.to_ascii_lowercase();
    if lower_fam.contains("italic") && style == FontStyle::Normal && names.subfamily.to_ascii_lowercase().contains("italic") {
        style = FontStyle::Italic;
    }
    let face = FaceInfo {
        file,
        index,
        family: names.family,
        families: names.families,
        full_name: names.full_name,
        postscript_name: names.postscript_name,
        weight: wr,
        stretch: sr,
        style,
        monospace: post.as_ref().and_then(|p| u32_at(p, 12)).unwrap_or(0) != 0,
        color: has_colr,
        variable,
        unicode_ranges: ranges,
        system: Some(SystemFace::default()),
    };
    match fvar {
        Some(fv) => out.extend(system::faces(face, &name_t, &fv)),
        None => out.push(face),
    }
    Some(())
}

/// Indexa un archivo (todas sus caras si es coleccion).
pub fn index_file(src: &dyn FontSource, file: u32) -> Vec<FaceInfo> {
    let mut v = Vec::new();
    let Some(h) = src.read(file, 0, 12) else { return v };
    match tag_at(&h, 0).map(|t| t.0) {
        Some(t) if &t == b"ttcf" => {
            let n = u32_at(&h, 8).unwrap_or(0).min(font::MAX_COLLECTION_FACES);
            let Some(offs) = src.read(file, 12, n as usize * 4) else { return v };
            for i in 0..n {
                if let Some(o) = u32_at(&offs, i as usize * 4) {
                    index_face(src, file, o as u64, i, &mut v);
                }
            }
        }
        Some([0, 1, 0, 0]) | Some([b'O', b'T', b'T', b'O']) | Some([b't', b'r', b'u', b'e']) => {
            index_face(src, file, 0, 0, &mut v);
        }
        _ => {}
    }
    v
}

struct LoadCache {
    data: HashMap<u32, (FontBytes, u64)>,
    fonts: HashMap<u32, Font>,
    bytes: usize,
    clock: u64,
}

/// Base de fuentes compartible entre hilos.
pub struct FontDb {
    faces: Vec<FaceInfo>,
    by_family: HashMap<String, Vec<u32>>,
    source: Arc<dyn FontSource>,
    memory: Mutex<Vec<FontBytes>>,
    cache: Mutex<LoadCache>,
    budget: usize,
    fallback: Mutex<HashMap<(u32, u32), Option<u32>>>,
    /// Claves propias de algunas caras (las de una pagina): siguen a la cara aunque la base se
    /// rehaga con otro orden. Las demas usan su id de cara.
    keys: HashMap<u32, u64>,
}

/// Identificadores de archivo a partir de este valor son fuentes en memoria.
pub const MEMORY_FILE_BASE: u32 = 0x8000_0000;

impl FontDb {
    /// Crea la base a partir de un indice ya construido (p. ej. recibido por IPC).
    pub fn new(faces: Vec<FaceInfo>, source: Arc<dyn FontSource>, budget_bytes: usize) -> FontDb {
        let mut db = FontDb {
            faces: Vec::new(),
            by_family: HashMap::new(),
            source,
            memory: Mutex::new(Vec::new()),
            cache: Mutex::new(LoadCache { data: HashMap::new(), fonts: HashMap::new(), bytes: 0, clock: 0 }),
            budget: budget_bytes,
            fallback: Mutex::new(HashMap::new()),
            keys: HashMap::new(),
        };
        for f in faces {
            db.push_face(f);
        }
        db
    }

    fn push_face(&mut self, f: FaceInfo) -> u32 {
        let id = self.faces.len() as u32;
        for fam in &f.families {
            let k = fam.to_lowercase();
            let e = self.by_family.entry(k).or_default();
            if !e.contains(&id) {
                e.push(id);
            }
        }
        for extra in [&f.family, &f.full_name, &f.postscript_name] {
            if !extra.is_empty() {
                let e = self.by_family.entry(extra.to_lowercase()).or_default();
                if !e.contains(&id) {
                    e.push(id);
                }
            }
        }
        self.faces.push(f);
        id
    }

    /// Indexa todos los archivos de una fuente de bytes.
    pub fn index(source: Arc<dyn FontSource>, budget_bytes: usize) -> FontDb {
        let mut faces = Vec::new();
        for f in 0..source.file_count().min(MAX_FILES as u32) {
            faces.extend(index_file(&*source, f));
        }
        FontDb::new(faces, source, budget_bytes)
    }

    /// Indexa las fuentes del sistema.
    pub fn system(budget_bytes: usize) -> FontDb {
        FontDb::index(Arc::new(DirSource::system()), budget_bytes)
    }

    /// Anade una fuente en memoria (p. ej. web font ya descargada). Devuelve las caras nuevas.
    /// Las familias se registran con `family` si se da (nombre de @font-face).
    pub fn add_memory_font(&mut self, bytes: Vec<u8>, family: Option<&str>) -> Vec<u32> {
        let data: FontBytes = match Font::from_bytes(bytes, 0) {
            Ok(f) => f.data().clone(),
            Err(_) => return Vec::new(),
        };
        let file = {
            let mut m = self.memory.lock().unwrap_or_else(|e| e.into_inner());
            m.push(data.clone());
            MEMORY_FILE_BASE + (m.len() as u32 - 1)
        };
        let src = MemSource(data.clone());
        let mut out = Vec::new();
        // De una pagina llega una cara por cara, sin lo que se hace con las del sistema.
        let mut faces = index_file(&src, 0);
        faces.dedup_by_key(|f| f.index);
        for mut fi in faces {
            fi.file = file;
            fi.system = None;
            if let Some(f) = family {
                fi.families.insert(0, f.to_string());
                fi.family = f.to_string();
            }
            out.push(self.push_face(fi));
        }
        out
    }

    pub fn faces(&self) -> &[FaceInfo] {
        &self.faces
    }
    pub fn face(&self, id: u32) -> Option<&FaceInfo> {
        self.faces.get(id as usize)
    }
    /// Caras cuyo nombre de familia (cualquier idioma) coincide sin distinguir mayusculas.
    pub fn family_faces(&self, family: &str) -> &[u32] {
        self.by_family.get(&family.trim().to_lowercase()).map(|v| v.as_slice()).unwrap_or(&[])
    }

    /// Seleccion CSS Fonts 4 (5.2) dentro de una familia.
    pub fn match_family(&self, family: &str, q: &FontQuery) -> Option<u32> {
        // Chrome entiende «system-ui» tambien entre comillas.
        let family = if family.eq_ignore_ascii_case("system-ui") { "Segoe UI" } else { family };
        let cands = self.family_faces(family);
        select(&self.faces, cands, q)
    }

    /// Primera cara disponible para una lista de familias CSS.
    pub fn match_families(&self, families: &[FamilyName], q: &FontQuery) -> Option<u32> {
        self.match_families_for(families, q, None)
    }

    /// Como [`FontDb::match_families`], con las genericas del idioma `lang`.
    pub fn match_families_for(&self, families: &[FamilyName], q: &FontQuery, lang: Option<&str>) -> Option<u32> {
        for f in families {
            match f {
                FamilyName::Named(n) => {
                    if let Some(id) = self.match_family(n, q) {
                        return Some(id);
                    }
                }
                g => {
                    for n in g.windows_families_for(lang) {
                        if let Some(id) = self.match_family(n, q) {
                            return Some(id);
                        }
                    }
                }
            }
        }
        None
    }

    /// Cara por defecto (Times New Roman como Chrome, o la primera disponible).
    pub fn default_face(&self, q: &FontQuery) -> Option<u32> {
        self.match_families(&[FamilyName::Serif, FamilyName::SansSerif], q).or(if self.faces.is_empty() { None } else { Some(0) })
    }

    fn load_data(&self, file: u32) -> Option<FontBytes> {
        if file >= MEMORY_FILE_BASE {
            return self.memory.lock().ok()?.get((file - MEMORY_FILE_BASE) as usize).cloned();
        }
        {
            let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            c.clock += 1;
            let clock = c.clock;
            if let Some(e) = c.data.get_mut(&file) {
                e.1 = clock;
                return Some(e.0.clone());
            }
        }
        let d = self.source.load(file)?;
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        c.clock += 1;
        let clock = c.clock;
        if self.source.mapped() {
            c.data.insert(file, (d.clone(), clock));
            return Some(d);
        }
        c.bytes += d.len();
        if let Some(old) = c.data.insert(file, (d.clone(), clock)) {
            c.bytes -= old.0.len();
        }
        // Expulsa los menos usados hasta caber (los Arc vivos siguen siendo validos).
        while c.bytes > self.budget && c.data.len() > 1 {
            let Some((&victim, _)) = c.data.iter().filter(|(k, _)| **k != file).min_by_key(|(_, v)| v.1) else { break };
            if let Some(v) = c.data.remove(&victim) {
                c.bytes -= v.0.len();
            }
            let faces = &self.faces;
            c.fonts.retain(|id, _| faces.get(*id as usize).is_some_and(|f| f.file != victim));
        }
        Some(d)
    }

    /// Fija la clave de una cara. La cache de glifos del rasterizador va por clave y es comun a
    /// todo el proceso: una cara que no es la misma en todas las bases (las de una pagina, cuyo id
    /// cambia al rehacerla) necesita una clave propia, o sus glifos se confunden con los de otra.
    pub fn set_face_key(&mut self, face: u32, key: u64) {
        self.keys.insert(face, key);
        self.cache.get_mut().unwrap_or_else(|e| e.into_inner()).fonts.remove(&face);
    }

    /// Clave de la fuente de una cara: la fijada con [`FontDb::set_face_key`] o, si no, su id.
    pub fn face_font_key(&self, face: u32) -> u64 {
        self.keys.get(&face).copied().unwrap_or_else(|| face_key(face))
    }

    /// Abre una cara (instancia por defecto). La clave de la fuente es estable: la de
    /// [`FontDb::face_font_key`].
    pub fn load(&self, face: u32) -> Option<Font> {
        {
            let c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
            if let Some(f) = c.fonts.get(&face) {
                let f = f.clone();
                let file = self.faces.get(face as usize)?.file;
                drop(c);
                // Refresca el uso del archivo.
                let _ = self.load_data(file);
                return Some(f);
            }
        }
        let info = self.faces.get(face as usize)?;
        let data = self.load_data(info.file)?;
        let f = Font::from_data(data, info.index).ok()?.with_key(self.face_font_key(face));
        let mut c = self.cache.lock().unwrap_or_else(|e| e.into_inner());
        if c.data.contains_key(&info.file) || info.file >= MEMORY_FILE_BASE {
            c.fonts.insert(face, f.clone());
        }
        Some(f)
    }

    /// Abre una cara ajustando ejes de variacion al estilo pedido y calcula simulaciones.
    pub fn instance(&self, face: u32, q: &FontQuery) -> Option<(Font, Synthesis)> {
        let f = self.load(face)?;
        let info = self.faces.get(face as usize)?;
        let mut vals = Vec::new();
        let mut synth = Synthesis::default();
        for a in f.axes() {
            match &a.tag.0 {
                // La de una pagina no pasa de lo que declara su regla; la del sistema, a su instancia.
                b"wght" => {
                    let wanted = match &info.system {
                        Some(s) => system::nearest_weight(q.weight, &s.weights).unwrap_or(q.weight),
                        None => q.weight.max(info.weight.0).min(info.weight.1),
                    };
                    vals.push((a.tag, wanted.clamp(a.min, a.max)));
                }
                b"opsz" => vals.extend(info.system.as_ref().and_then(|s| s.opsz).map(|v| (a.tag, v.clamp(a.min, a.max)))),
                b"wdth" => {
                    let wanted = if info.system.is_some() { q.stretch } else { q.stretch.max(info.stretch.0).min(info.stretch.1) };
                    vals.push((a.tag, wanted.clamp(a.min, a.max)));
                }
                b"ital" if q.style == FontStyle::Italic => vals.push((a.tag, 1.0f32.clamp(a.min, a.max))),
                b"slnt" if q.style != FontStyle::Normal => vals.push((a.tag, (-14.0f32).clamp(a.min, a.max))),
                _ => {}
            }
        }
        let f = if vals.is_empty() { f } else { f.with_variations(&vals) };
        let has_wght = f.axes().iter().any(|a| a.tag == Tag(*b"wght"));
        // La negrita que la regla de una pagina no ofrece se simula aunque la fuente tenga el eje.
        if q.weight >= 600.0 && info.weight.1 < 600.0 && (!has_wght || info.system.is_none()) {
            synth.bold = true;
        }
        let slant_axis = f.axes().iter().any(|a| a.tag == Tag(*b"ital") || a.tag == Tag(*b"slnt"));
        if q.style != FontStyle::Normal && info.style == FontStyle::Normal && !slant_axis {
            synth.italic = true;
        }
        Some((f, synth))
    }

    /// Bytes de datos de fuente cargados actualmente en la cache.
    pub fn cached_bytes(&self) -> usize {
        self.cache.lock().map(|c| c.bytes).unwrap_or(0)
    }

    /// Cara que puede dibujar `c` cuando la lista principal no puede (fallback por caracter).
    pub fn fallback(&self, c: char, q: &FontQuery, lang: Option<&str>) -> Option<u32> {
        // Los ideogramas dependen del idioma, que entra en la clave.
        let key = (c as u32, q.cache_key() | han_language(lang) << 24);
        if let Some(r) = self.fallback.lock().ok().and_then(|m| m.get(&key).copied()) {
            return r;
        }
        let r = self.fallback_uncached(c, q, lang);
        if let Ok(mut m) = self.fallback.lock() {
            if m.len() >= MAX_FALLBACK_CACHE {
                m.clear();
            }
            m.insert(key, r);
        }
        r
    }

    fn fallback_uncached(&self, c: char, q: &FontQuery, lang: Option<&str>) -> Option<u32> {
        let cp = c as u32;
        let sc = unicode::script(cp);
        let mut tried: Vec<u32> = Vec::new();
        let mut loads = 0;
        let mut try_face = |id: u32, tried: &mut Vec<u32>| -> Option<u32> {
            if tried.contains(&id) || loads >= MAX_FALLBACK_LOADS {
                return None;
            }
            tried.push(id);
            loads += 1;
            let f = self.load(id)?;
            if f.has_char(c) { Some(id) } else { None }
        };
        let emoji = is_emoji_presentation(cp);
        let mut fams: Vec<&str> = Vec::new();
        if emoji {
            fams.push("Segoe UI Emoji");
        }
        fams.extend_from_slice(script_fallback_families(sc, lang));
        fams.extend_from_slice(&["Segoe UI", "Arial", "Segoe UI Symbol", "Segoe UI Emoji", "Segoe UI Historic", "Cambria Math", "Microsoft YaHei"]);
        for fam in fams {
            if let Some(id) = self.match_family(fam, q)
                && let Some(r) = try_face(id, &mut tried)
            {
                return Some(r);
            }
        }
        // Caras cuyo OS/2 declara el bloque, una por familia, con el estilo pedido.
        let bit = unicode_range_bit(cp);
        let mut seen_fam: Vec<&str> = Vec::new();
        for (i, f) in self.faces.iter().enumerate() {
            let declared = bit.is_some_and(|b| f.unicode_ranges[(b / 32) as usize] & (1 << (b % 32)) != 0);
            if !declared || seen_fam.contains(&f.family.as_str()) {
                continue;
            }
            seen_fam.push(&f.family);
            let id = self.match_family(&f.family, q).unwrap_or(i as u32);
            if let Some(r) = try_face(id, &mut tried) {
                return Some(r);
            }
        }
        None
    }
}

fn face_key(face: u32) -> u64 {
    // Bit alto para no chocar con las claves generadas por `fresh_key`.
    (1u64 << 63) | ((face as u64) << 16)
}

struct MemSource(FontBytes);
impl FontSource for MemSource {
    fn file_count(&self) -> u32 {
        1
    }
    fn read(&self, _file: u32, offset: u64, len: usize) -> Option<Vec<u8>> {
        let o = usize::try_from(offset).ok()?;
        let end = o.saturating_add(len).min(self.0.len());
        self.0.get(o..end).map(|s| s.to_vec())
    }
    fn load(&self, _file: u32) -> Option<FontBytes> {
        Some(self.0.clone())
    }
}

fn dist_key(d: f32, r: (f32, f32), lo: f32, hi: f32) -> (u8, f32) {
    if r.0 <= d && d <= r.1 {
        return (0, 0.0);
    }
    let v = d.clamp(r.0, r.1);
    if d >= lo && d <= hi {
        // Intervalo [lo, hi] (pesos 400-500): primero hacia arriba hasta hi.
        if v >= d && v <= hi {
            (1, v - d)
        } else if v < d {
            (2, d - v)
        } else {
            (3, v - d)
        }
    } else if d < lo {
        if v <= d { (1, d - v) } else { (2, v - d) }
    } else if v >= d {
        (1, v - d)
    } else {
        (2, d - v)
    }
}

fn select(faces: &[FaceInfo], cands: &[u32], q: &FontQuery) -> Option<u32> {
    if cands.is_empty() {
        return None;
    }
    let get = |id: &u32| faces.get(*id as usize);
    // 1. Anchura: <=100 prefiere mas estrecho.
    let sk = |f: &FaceInfo| if q.stretch <= 100.0 { dist_key(q.stretch, f.stretch, -1.0, -1.0) } else { dist_key(q.stretch, f.stretch, 1e9, 1e9) };
    let best = cands.iter().filter_map(get).map(sk).min_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1)))?;
    let c1: Vec<u32> = cands.iter().copied().filter(|id| get(id).map(sk) == Some(best)).collect();
    // 2. Estilo.
    let order: [FontStyle; 3] = match q.style {
        FontStyle::Italic => [FontStyle::Italic, FontStyle::Oblique, FontStyle::Normal],
        FontStyle::Oblique => [FontStyle::Oblique, FontStyle::Italic, FontStyle::Normal],
        FontStyle::Normal => [FontStyle::Normal, FontStyle::Oblique, FontStyle::Italic],
    };
    let style = order.iter().find(|s| c1.iter().any(|id| get(id).is_some_and(|f| f.style == **s)))?;
    let c2: Vec<u32> = c1.into_iter().filter(|id| get(id).is_some_and(|f| f.style == *style)).collect();
    // 3. Peso.
    // Con las del sistema mandan la distancia y despues el lado; con las de una pagina, el tramo y
    // despues la distancia.
    let system = c2.iter().all(|id| get(id).is_some_and(|f| f.system.is_some()));
    let wk = |f: &FaceInfo| {
        let Some(own) = f.system.as_ref().filter(|_| system) else {
            let (range, distance) = dist_key(q.weight, f.weight, 400.0, 500.0);
            return (f32::from(range), distance);
        };
        let v = system::nearest_weight(q.weight, &own.weights).unwrap_or_else(|| q.weight.clamp(f.weight.0, f.weight.1));
        let (distance, side) = system::weight_order(q.weight, v);
        (distance, f32::from(side))
    };
    c2.iter().copied().min_by(|a, b| {
        let (ka, kb) = (get(a).map(wk).unwrap_or((1e9, 0.0)), get(b).map(wk).unwrap_or((1e9, 0.0)));
        ka.0.total_cmp(&kb.0).then(ka.1.total_cmp(&kb.1)).then(a.cmp(b))
    })
}

/// Presentacion emoji por defecto (aproximada: Extended_Pictographic fuera de ASCII y
/// de flechas/simbolos de texto comunes, mas indicadores regionales).
pub fn is_emoji_presentation(c: u32) -> bool {
    (0x1F1E6..=0x1F1FF).contains(&c)
        || (c >= 0x1F000 && unicode::is_extended_pictographic(c))
        || matches!(c, 0x231A | 0x231B | 0x23E9..=0x23EC | 0x23F0 | 0x23F3 | 0x25FD | 0x25FE | 0x2614 | 0x2615 | 0x2648..=0x2653 | 0x267F | 0x2693 | 0x26A1 | 0x26AA | 0x26AB | 0x26BD | 0x26BE | 0x26C4 | 0x26C5 | 0x26CE | 0x26D4 | 0x26EA | 0x26F2 | 0x26F3 | 0x26F5 | 0x26FA | 0x26FD | 0x2705 | 0x270A | 0x270B | 0x2728 | 0x274C | 0x274E | 0x2753..=0x2755 | 0x2757 | 0x2795..=0x2797 | 0x27B0 | 0x27BF | 0x2B1B | 0x2B1C | 0x2B50 | 0x2B55)
}

/// El chino de `lang` (en minusculas) se escribe en caracteres tradicionales.
fn traditional_han(lang: &str) -> bool {
    lang.starts_with("yue") || lang.contains("hant") || (!lang.contains("hans") && ["-tw", "-hk", "-mo"].iter().any(|s| lang.contains(s)))
}

/// Que fuentes de ideogramas tocan con `lang`: japones, coreano, chino tradicional u otro.
fn han_language(lang: Option<&str>) -> u32 {
    let lang = lang.unwrap_or("").to_ascii_lowercase();
    match lang.split(['-', '_']).next().unwrap_or("") {
        "ja" => 1,
        "ko" => 2,
        "zh" | "yue" if traditional_han(&lang) => 3,
        _ => 0,
    }
}

/// Familias de fallback por escritura (equivalencias de Chrome en Windows).
pub fn script_fallback_families(sc: Script, lang: Option<&str>) -> &'static [&'static str] {
    let lang = lang.unwrap_or("").to_ascii_lowercase();
    match &sc.iso() {
        b"Arab" => &["Segoe UI", "Tahoma", "Arial"],
        b"Hebr" => &["Segoe UI", "Arial", "Tahoma"],
        b"Thai" => &["Leelawadee UI", "Tahoma"],
        b"Laoo" | b"Khmr" | b"Bugi" | b"Java" => &["Leelawadee UI"],
        b"Deva" | b"Beng" | b"Guru" | b"Gujr" | b"Orya" | b"Taml" | b"Telu" | b"Knda" | b"Mlym" | b"Sinh" | b"Olck" | b"Sora" => &["Nirmala UI"],
        b"Hira" | b"Kana" => &["Yu Gothic", "Yu Gothic UI", "Meiryo", "MS Gothic"],
        b"Hang" => &["Malgun Gothic"],
        b"Bopo" => &["Microsoft JhengHei"],
        b"Hani" => match han_language(Some(&lang)) {
            1 => &["Yu Gothic", "Meiryo", "MS Gothic", "Microsoft YaHei"],
            2 => &["Malgun Gothic", "Microsoft YaHei"],
            3 => &["Microsoft JhengHei", "PMingLiU", "Microsoft YaHei"],
            _ => &["Microsoft YaHei", "SimSun", "Yu Gothic", "Malgun Gothic"],
        },
        b"Ethi" | b"Tfng" | b"Nkoo" | b"Vaii" | b"Adlm" => &["Ebrima"],
        b"Geor" | b"Armn" => &["Segoe UI", "Sylfaen"],
        b"Tibt" => &["Microsoft Himalaya"],
        b"Mong" => &["Mongolian Baiti"],
        b"Yiii" => &["Microsoft Yi Baiti"],
        b"Cher" | b"Cans" | b"Osge" => &["Gadugi"],
        b"Mymr" => &["Myanmar Text"],
        b"Thaa" => &["MV Boli"],
        b"Tale" => &["Microsoft Tai Le"],
        b"Talu" => &["Microsoft New Tai Lue"],
        b"Phag" => &["Microsoft PhagsPa"],
        b"Brai" => &["Segoe UI Symbol"],
        b"Grek" | b"Cyrl" | b"Latn" => &["Segoe UI", "Arial", "Times New Roman"],
        _ => &["Segoe UI Historic", "Segoe UI Symbol"],
    }
}

/// Bit de ulUnicodeRange (OS/2) para los bloques principales.
fn unicode_range_bit(c: u32) -> Option<u32> {
    const T: &[(u32, u32, u32)] = &[
        (0x0000, 0x007F, 0),
        (0x0080, 0x00FF, 1),
        (0x0100, 0x017F, 2),
        (0x0180, 0x024F, 3),
        (0x0250, 0x02AF, 4),
        (0x02B0, 0x02FF, 5),
        (0x0300, 0x036F, 6),
        (0x0370, 0x03FF, 7),
        (0x2C80, 0x2CFF, 8),
        (0x0400, 0x052F, 9),
        (0x0530, 0x058F, 10),
        (0x0590, 0x05FF, 11),
        (0xA500, 0xA63F, 12),
        (0x0600, 0x06FF, 13),
        (0x07C0, 0x07FF, 14),
        (0x0900, 0x097F, 15),
        (0x0980, 0x09FF, 16),
        (0x0A00, 0x0A7F, 17),
        (0x0A80, 0x0AFF, 18),
        (0x0B00, 0x0B7F, 19),
        (0x0B80, 0x0BFF, 20),
        (0x0C00, 0x0C7F, 21),
        (0x0C80, 0x0CFF, 22),
        (0x0D00, 0x0D7F, 23),
        (0x0E00, 0x0E7F, 24),
        (0x0E80, 0x0EFF, 25),
        (0x10A0, 0x10FF, 26),
        (0x1B00, 0x1B7F, 27),
        (0x1100, 0x11FF, 28),
        (0x1E00, 0x1EFF, 29),
        (0x1F00, 0x1FFF, 30),
        (0x2000, 0x206F, 31),
        (0x2070, 0x209F, 32),
        (0x20A0, 0x20CF, 33),
        (0x20D0, 0x20FF, 34),
        (0x2100, 0x214F, 35),
        (0x2150, 0x218F, 36),
        (0x2190, 0x21FF, 37),
        (0x2200, 0x22FF, 38),
        (0x2300, 0x23FF, 39),
        (0x2400, 0x243F, 40),
        (0x2440, 0x245F, 41),
        (0x2460, 0x24FF, 42),
        (0x2500, 0x257F, 43),
        (0x2580, 0x259F, 44),
        (0x25A0, 0x25FF, 45),
        (0x2600, 0x26FF, 46),
        (0x2700, 0x27BF, 47),
        (0x3000, 0x303F, 48),
        (0x3040, 0x309F, 49),
        (0x30A0, 0x30FF, 50),
        (0x3100, 0x312F, 51),
        (0x3130, 0x318F, 52),
        (0xA840, 0xA87F, 53),
        (0x3200, 0x32FF, 54),
        (0x3300, 0x33FF, 55),
        (0xAC00, 0xD7AF, 56),
        (0x10000, 0x10FFFF, 57),
        (0x10900, 0x1091F, 58),
        (0x4E00, 0x9FFF, 59),
        (0xE000, 0xF8FF, 60),
        (0x31C0, 0x31EF, 61),
        (0xFB00, 0xFB4F, 62),
        (0xFB50, 0xFDFF, 63),
        (0xFE20, 0xFE2F, 64),
        (0xFE10, 0xFE1F, 65),
        (0xFE50, 0xFE6F, 66),
        (0xFE70, 0xFEFF, 67),
        (0xFF00, 0xFFEF, 68),
        (0xFFF0, 0xFFFF, 69),
        (0x0F00, 0x0FFF, 70),
        (0x0700, 0x074F, 71),
        (0x0780, 0x07BF, 72),
        (0x0D80, 0x0DFF, 73),
        (0x1000, 0x109F, 74),
        (0x1200, 0x139F, 75),
        (0x13A0, 0x13FF, 76),
        (0x1400, 0x167F, 77),
        (0x1680, 0x169F, 78),
        (0x16A0, 0x16FF, 79),
        (0x1780, 0x17FF, 80),
        (0x1800, 0x18AF, 81),
        (0x2800, 0x28FF, 82),
        (0xA000, 0xA4CF, 83),
        (0x1D400, 0x1D7FF, 89),
    ];
    let mut best = None;
    for &(a, b, bit) in T {
        if c >= a && c <= b && bit != 57 {
            best = Some(bit);
        }
    }
    best.or(if c >= 0x10000 { Some(57) } else { None })
}

// ---------- Serializacion del indice (para enviarlo al renderer por IPC) ----------

const INDEX_MAGIC: &[u8; 4] = b"RSFI";
/// Longitud maxima de una cadena del indice.
const MAX_STR: usize = 1024;
/// Maximo de pesos con nombre de una cara del indice.
const MAX_WEIGHTS: usize = 64;

fn put_str(out: &mut Vec<u8>, s: &str) {
    let b = &s.as_bytes()[..s.len().min(MAX_STR)];
    // Evita cortar en mitad de un caracter.
    let mut n = b.len();
    while n > 0 && !s.is_char_boundary(n) {
        n -= 1;
    }
    out.extend_from_slice(&(n as u16).to_le_bytes());
    out.extend_from_slice(&b[..n]);
}

/// Serializa un indice de caras.
pub fn encode_index(faces: &[FaceInfo]) -> Vec<u8> {
    let mut o = Vec::new();
    o.extend_from_slice(INDEX_MAGIC);
    o.extend_from_slice(&(faces.len() as u32).to_le_bytes());
    for f in faces {
        o.extend_from_slice(&f.file.to_le_bytes());
        o.extend_from_slice(&f.index.to_le_bytes());
        put_str(&mut o, &f.family);
        o.push(f.families.len().min(255) as u8);
        for s in f.families.iter().take(255) {
            put_str(&mut o, s);
        }
        put_str(&mut o, &f.full_name);
        put_str(&mut o, &f.postscript_name);
        for v in [f.weight.0, f.weight.1, f.stretch.0, f.stretch.1] {
            o.extend_from_slice(&v.to_le_bytes());
        }
        o.push(f.style as u8);
        o.push(f.monospace as u8 | (f.color as u8) << 1 | (f.variable as u8) << 2);
        for r in f.unicode_ranges {
            o.extend_from_slice(&r.to_le_bytes());
        }
        // Lo propio de las del sistema: 0 si no lo es; si lo es, 1 o 2 (con tamano optico).
        match &f.system {
            None => o.push(0),
            Some(s) => {
                o.push(1 + u8::from(s.opsz.is_some()));
                if let Some(v) = s.opsz {
                    o.extend_from_slice(&v.to_le_bytes());
                }
                let n = s.weights.len().min(MAX_WEIGHTS);
                o.push(n as u8);
                for w in s.weights.iter().take(n) {
                    o.extend_from_slice(&w.to_le_bytes());
                }
            }
        }
    }
    o
}

struct Le<'a> {
    d: &'a [u8],
    p: usize,
}
impl Le<'_> {
    fn take(&mut self, n: usize) -> Option<&[u8]> {
        let s = self.d.get(self.p..self.p.checked_add(n)?)?;
        self.p += n;
        Some(s)
    }
    fn u8(&mut self) -> Option<u8> {
        Some(self.take(1)?[0])
    }
    fn u16(&mut self) -> Option<u16> {
        let b = self.take(2)?;
        Some(u16::from_le_bytes([b[0], b[1]]))
    }
    fn u32(&mut self) -> Option<u32> {
        let b = self.take(4)?;
        Some(u32::from_le_bytes([b[0], b[1], b[2], b[3]]))
    }
    fn f32(&mut self) -> Option<f32> {
        let v = f32::from_bits(self.u32()?);
        if v.is_finite() { Some(v) } else { None }
    }
    fn str(&mut self) -> Option<String> {
        let n = self.u16()? as usize;
        if n > MAX_STR {
            return None;
        }
        String::from_utf8(self.take(n)?.to_vec()).ok()
    }
}

/// Decodifica un indice validando todo (entrada hostil).
pub fn decode_index(d: &[u8]) -> Option<Vec<FaceInfo>> {
    let mut r = Le { d, p: 0 };
    if r.take(4)? != INDEX_MAGIC {
        return None;
    }
    let n = r.u32()? as usize;
    // Cada cara ocupa al menos 50 bytes: la cuenta no puede exceder la entrada.
    if n > d.len() / 50 + 1 || n > MAX_FILES * 64 {
        return None;
    }
    let mut v = Vec::with_capacity(n);
    for _ in 0..n {
        let file = r.u32()?;
        let index = r.u32()?;
        let family = r.str()?;
        let nf = r.u8()? as usize;
        let mut families = Vec::with_capacity(nf);
        for _ in 0..nf {
            families.push(r.str()?);
        }
        let full_name = r.str()?;
        let postscript_name = r.str()?;
        let w0 = r.f32()?;
        let w1 = r.f32()?;
        let s0 = r.f32()?;
        let s1 = r.f32()?;
        if !(1.0..=1000.0).contains(&w0) || !(w0..=1000.0).contains(&w1) || !(1.0..=1000.0).contains(&s0) || !(s0..=1000.0).contains(&s1) {
            return None;
        }
        let style = match r.u8()? {
            0 => FontStyle::Normal,
            1 => FontStyle::Italic,
            2 => FontStyle::Oblique,
            _ => return None,
        };
        let fl = r.u8()?;
        let mut ur = [0u32; 4];
        for x in &mut ur {
            *x = r.u32()?;
        }
        let system = match r.u8()? {
            0 => None,
            kind @ 1..=2 => {
                let opsz = if kind == 2 { Some(r.f32()?) } else { None };
                let weights = (0..r.u8()?).map(|_| r.f32()).collect::<Option<Vec<f32>>>()?;
                Some(SystemFace { weights, opsz })
            }
            _ => return None,
        };
        v.push(FaceInfo {
            file,
            index,
            family,
            families,
            full_name,
            postscript_name,
            weight: (w0, w1),
            stretch: (s0, s1),
            style,
            monospace: fl & 1 != 0,
            color: fl & 2 != 0,
            variable: fl & 4 != 0,
            unicode_ranges: ur,
            system,
        });
    }
    if r.p != d.len() {
        return None;
    }
    Some(v)
}
