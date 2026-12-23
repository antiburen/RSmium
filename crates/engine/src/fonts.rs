//! Fuentes web (`@font-face`): que caras hacen falta, su descarga, los plazos de
//! `font-display` y la base de fuentes de la pagina con las que ya llegaron.
//!
//! La base del proceso es comun a todas las paginas; la de una pagina con fuentes web lee los
//! archivos del sistema a traves de ella, sin copiarlos.
//!
//! No soportado: elegir por `unicode-range` entre varias caras del mismo peso y estilo dentro
//! de un mismo texto (`rsm-text` elige una por familia), `size-adjust`, `ascent-override` y
//! demas descriptores de metricas, y la API `FontFace`.

use crate::host::Waker;
use crate::limits::*;
use crate::pool;
use rsm_css::values::{ContentItem, Display, FontFamily};
use rsm_css::{Font as CssFont, FontDisplay, FontFaceRule, FontSource as CssSource, PseudoElement, StyleEngine, values::Content};
use rsm_dom::Document;
use rsm_text::{FaceInfo, Font, FontBytes, FontDb, FontSource, FontStyle};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::sync::mpsc::{Receiver, Sender, channel};
use std::time::{Duration, Instant};

/// Los archivos a partir de este numero son de la pagina.
const WEB_FILE: u32 = 1 << 24;
const LONG_BLOCK: Duration = Duration::from_secs(3);
const SHORT_BLOCK: Duration = Duration::from_millis(100);

enum State {
    Idle,
    Loading { since: Instant },
    Ready { info: Box<FaceInfo>, data: Option<FontBytes>, key: u64 },
    Failed,
}

struct Face {
    id: usize,
    rule: Rc<FontFaceRule>,
    family: String,
    state: State,
    /// Siguiente origen que probar.
    next: usize,
    buf: Vec<u8>,
    /// Cara de un `FontFace` que se carga sin estar en `document.fonts`: no se usa para pintar.
    hidden: bool,
}

struct PageSource {
    base: Arc<FontDb>,
    /// Alguna cara de cada archivo de la base.
    faces: HashMap<u32, u32>,
    web: Vec<FontBytes>,
}

impl FontSource for PageSource {
    fn file_count(&self) -> u32 {
        WEB_FILE + self.web.len() as u32
    }
    fn read(&self, file: u32, offset: u64, len: usize) -> Option<Vec<u8>> {
        let d = self.load(file)?;
        let a = usize::try_from(offset).ok()?.min(d.len());
        Some(d[a..a.saturating_add(len).min(d.len())].to_vec())
    }
    fn load(&self, file: u32) -> Option<FontBytes> {
        if file >= WEB_FILE {
            return self.web.get((file - WEB_FILE) as usize).cloned();
        }
        Some(self.base.load(*self.faces.get(&file)?)?.data().clone())
    }
}

/// Descarga que hay que iniciar; `face` es el identificador de la cara.
pub(crate) struct FontRequest {
    pub face: usize,
    pub url: rsm_css::values::UrlRef,
}

type Opened = (usize, Option<Font>);

pub(crate) struct WebFonts {
    base: Arc<FontDb>,
    faces: Vec<Face>,
    by_family: HashMap<String, Vec<usize>>,
    /// Ultimo identificador de cara repartido: una descarga cuya cara ya no existe se ignora.
    next_id: usize,
    bytes: usize,
    tx: Sender<Opened>,
    rx: Receiver<Opened>,
    waker: Waker,
    /// Estilos de fuente ya revisados en la ultima pasada, para no repetir el trabajo.
    stale: bool,
}

impl WebFonts {
    pub fn new(base: Arc<FontDb>, waker: Waker) -> Self {
        let (tx, rx) = channel();
        Self { base, faces: Vec::new(), by_family: HashMap::new(), next_id: 0, bytes: 0, tx, rx, waker, stale: false }
    }

    /// Estado de la cara de `rule` como lo da `FontFace.status`. Una cara que solo tiene origenes
    /// `local()` se queda en `unloaded`: su exito o su fallo diria que fuentes tiene instaladas el
    /// sistema (huella digital).
    pub fn status(&self, rule: &Rc<FontFaceRule>) -> &'static str {
        if rule.sources.iter().all(|s| matches!(s, CssSource::Local(_))) {
            return "unloaded";
        }
        match self.faces.iter().find(|f| Rc::ptr_eq(&f.rule, rule) || *f.rule == **rule).map(|f| &f.state) {
            Some(State::Loading { .. }) => "loading",
            Some(State::Ready { .. }) => "loaded",
            Some(State::Failed) => "error",
            Some(State::Idle) | None => "unloaded",
        }
    }

    /// Empieza a descargar la cara de `rule` aunque ningun texto la pida (`FontFace.load()`).
    pub fn force(&mut self, rule: &Rc<FontFaceRule>, now: Instant) -> Option<FontRequest> {
        let i = self.faces.iter().position(|f| Rc::ptr_eq(&f.rule, rule) || *f.rule == **rule)?;
        if !matches!(self.faces[i].state, State::Idle) {
            return None;
        }
        let r = self.start(i, now);
        if r.is_none() {
            self.stale = true;
        }
        r
    }

    pub fn is_empty(&self) -> bool {
        self.faces.is_empty()
    }

    /// Alguna cara sin pedir tiene un origen `local()`, que se carga sin esperar a la red.
    pub fn has_local(&self) -> bool {
        self.faces.iter().any(|f| matches!(f.state, State::Idle) && f.rule.sources.iter().any(|s| matches!(s, CssSource::Local(_))))
    }

    /// Adopta las reglas activas; las que van con `false` solo se descargan (`FontFace.load()` sin
    /// `document.fonts.add`). Las caras que siguen conservan su estado. Devuelve `true` si
    /// desaparecio alguna que se estaba usando o cambio cuales se usan.
    pub fn set_rules(&mut self, rules: Vec<(Rc<FontFaceRule>, bool)>) -> bool {
        let same = rules.len() == self.faces.len() && rules.iter().zip(&self.faces).all(|(a, b)| Rc::ptr_eq(&a.0, &b.rule) && a.1 != b.hidden);
        if same {
            return false;
        }
        let mut lost = false;
        // Las caras que siguen, esten donde esten, conservan su estado y su descarga.
        let mut old: Vec<Option<Face>> = std::mem::take(&mut self.faces).into_iter().map(Some).collect();
        for (rule, shown) in rules.into_iter().take(MAX_WEB_FONTS) {
            let same = |f: &&mut Option<Face>| f.as_ref().is_some_and(|f| Rc::ptr_eq(&rule, &f.rule) || *rule == *f.rule);
            let mut face = old.iter_mut().find(same).and_then(Option::take).unwrap_or_else(|| {
                self.next_id += 1;
                Face { id: self.next_id, family: rule.family.trim().to_lowercase(), rule, state: State::Idle, next: 0, buf: Vec::new(), hidden: !shown }
            });
            if face.hidden == shown {
                // Una cara ya cargada que empieza o deja de usarse cambia la base de fuentes.
                lost |= matches!(face.state, State::Ready { .. });
                face.hidden = !shown;
            }
            self.faces.push(face);
        }
        for f in old.into_iter().flatten() {
            if let State::Ready { data, .. } = f.state {
                lost = true;
                self.bytes = self.bytes.saturating_sub(data.map_or(0, |d| d.len()));
            }
        }
        self.by_family.clear();
        for (i, f) in self.faces.iter().enumerate().filter(|(_, f)| !f.hidden) {
            self.by_family.entry(f.family.clone()).or_default().push(i);
        }
        self.stale = true;
        lost
    }

    /// Busca que caras necesita el texto que se muestra e inicia sus descargas. Como en Chrome,
    /// el texto que no se pinta (`display: none`, el de `<script>` y `<style>`) no pide fuentes.
    pub fn needed(&mut self, doc: &Document, styles: &StyleEngine, now: Instant) -> (Vec<FontRequest>, bool) {
        let mut out = Vec::new();
        let idle = self.faces.iter().filter(|f| matches!(f.state, State::Idle)).count();
        if idle == 0 {
            return (out, false);
        }
        let mut wanted: HashSet<usize> = HashSet::new();
        let mut groups: HashMap<*const CssFont, Vec<Vec<usize>>> = HashMap::new();
        let mut next = doc.get(doc.root()).and_then(|n| n.first_child());
        while let Some(n) = next {
            let Some(node) = doc.get(n) else { break };
            let mut descend = false;
            if let Some(t) = node.as_text() {
                if let Some(st) = node.parent().and_then(|p| styles.style(p)) {
                    self.want(&st.font, t, &mut groups, &mut wanted);
                }
            } else if node.as_element().is_some() {
                let st = styles.style(n);
                // Sin estilo o sin caja, nada de lo de dentro se pinta.
                descend = st.as_ref().is_some_and(|s| s.layout.display != Display::None);
                if descend {
                    for p in [PseudoElement::Before, PseudoElement::After] {
                        let Some(pst) = styles.pseudo_style(n, p) else { continue };
                        if let Content::Items(items) = &pst.misc.content {
                            for i in items.iter() {
                                if let ContentItem::Text(s) = i {
                                    self.want(&pst.font, s, &mut groups, &mut wanted);
                                }
                            }
                        }
                    }
                    let control = node.as_element().is_some_and(|e| e.is_html("input") || e.is_html("textarea") || e.is_html("select"));
                    if control && let Some(st) = &st {
                        self.want(&st.font, "a", &mut groups, &mut wanted);
                    }
                }
            } else {
                descend = true;
            }
            if wanted.len() >= idle {
                break;
            }
            next = if descend { node.first_child() } else { None };
            // Siguiente en orden de documento sin bajar.
            let mut at = n;
            while next.is_none() {
                let Some(x) = doc.get(at) else { break };
                if let Some(s) = x.next_sibling() {
                    next = Some(s);
                } else if let Some(p) = x.parent().filter(|p| *p != doc.root()) {
                    at = p;
                } else {
                    break;
                }
            }
        }
        let mut ready = false;
        let mut wanted: Vec<usize> = wanted.into_iter().collect();
        wanted.sort_unstable();
        for i in wanted {
            if matches!(self.faces[i].state, State::Idle) {
                match self.start(i, now) {
                    Some(r) => out.push(r),
                    None => ready |= matches!(self.faces[i].state, State::Ready { .. }),
                }
            }
        }
        (out, ready)
    }

    /// Anota las caras que hacen falta para pintar `text` con `font`. Solo mira las que aun no
    /// se han pedido: las demas ya no cambian nada.
    fn want(&self, font: &Rc<CssFont>, text: &str, groups: &mut HashMap<*const CssFont, Vec<Vec<usize>>>, out: &mut HashSet<usize>) {
        let lists = groups.entry(Rc::as_ptr(font)).or_insert_with(|| {
            let named = font.font_family.iter().filter_map(|f| match f {
                FontFamily::Named(n) => self.by_family.get(&n.trim().to_lowercase()),
                FontFamily::Generic(_) => None,
            });
            named.map(|l| self.best(l, font)).collect()
        });
        if lists.is_empty() || text.trim().is_empty() {
            return;
        }
        for l in lists.iter() {
            for &i in l {
                if !matches!(self.faces[i].state, State::Idle) || out.contains(&i) {
                    continue;
                }
                let r = &self.faces[i].rule.unicode_range;
                let covers = r.is_empty() || text.chars().any(|c| !c.is_whitespace() && r.iter().any(|r| (r.0..=r.1).contains(&(c as u32))));
                if covers {
                    out.insert(i);
                }
            }
        }
    }

    /// Caras de una familia con el estilo y el peso mas cercanos a los pedidos.
    fn best(&self, list: &[usize], font: &CssFont) -> Vec<usize> {
        let italic = rsm_layout::text_style(font, None).query.style != FontStyle::Normal;
        let weight = font.font_weight.0;
        let score = |i: usize| {
            let r = &self.faces[i].rule;
            let slanted = !matches!(r.style, rsm_css::values::FontStyle::Normal);
            let (a, b) = r.weight;
            let d = if (a..=b).contains(&weight) {
                0.0
            } else {
                let near = weight.clamp(a, b);
                // Los pesos normales buscan antes hacia abajo y los altos hacia arriba.
                let wrong = (weight >= 500.0) != (near > weight);
                (near - weight).abs() + if wrong { 1000.0 } else { 0.0 }
            };
            (u8::from(slanted != italic), d)
        };
        let Some(top) = list.iter().map(|&i| score(i)).min_by(|a, b| a.0.cmp(&b.0).then(a.1.total_cmp(&b.1))) else { return Vec::new() };
        list.iter().copied().filter(|&i| score(i) == top).collect()
    }

    /// Prueba el siguiente origen de una cara. `None` si no hay nada que descargar.
    fn start(&mut self, i: usize, now: Instant) -> Option<FontRequest> {
        let base = self.base.clone();
        let f = &mut self.faces[i];
        f.buf = Vec::new();
        while let Some(s) = f.rule.sources.get(f.next) {
            f.next += 1;
            match s {
                CssSource::Local(name) => {
                    if let Some(info) = base.family_faces(name).first().and_then(|id| base.face(*id)) {
                        let info = describe(info.clone(), &f.rule, None);
                        f.state = State::Ready { info: Box::new(info), data: None, key: rsm_text::font::fresh_key() };
                        return None;
                    }
                }
                CssSource::Url { url, format } => {
                    let known = format.as_deref().is_none_or(|k| {
                        let k = k.to_ascii_lowercase();
                        k.starts_with("woff") || k.starts_with("truetype") || k.starts_with("opentype") || k == "collection"
                    });
                    if known {
                        let since = match f.state {
                            State::Loading { since } => since,
                            _ => now,
                        };
                        f.state = State::Loading { since };
                        return Some(FontRequest { face: f.id, url: url.clone() });
                    }
                }
            }
        }
        f.state = State::Failed;
        None
    }

    pub fn receive(&mut self, id: usize, data: &[u8]) {
        if let Some(f) = self.faces.iter_mut().find(|f| f.id == id)
            && f.buf.len() + data.len() <= MAX_FONT_BYTES
        {
            f.buf.extend_from_slice(data);
        }
    }

    /// Fin de una descarga. Si fallo, devuelve la del siguiente origen.
    pub fn finish(&mut self, id: usize, ok: bool, now: Instant) -> Option<FontRequest> {
        let i = self.faces.iter().position(|f| f.id == id)?;
        let f = &mut self.faces[i];
        if !ok || f.buf.is_empty() || f.buf.len() >= MAX_FONT_BYTES {
            return self.start(i, now);
        }
        let (buf, tx, waker) = (std::mem::take(&mut f.buf), self.tx.clone(), self.waker.clone());
        pool::spawn(move || {
            if tx.send((id, Font::from_bytes(buf, 0).ok())).is_ok() {
                waker();
            }
        });
        None
    }

    /// Fuentes ya abiertas: descargas que hay que iniciar, si hay que rehacer la base de la
    /// pagina y si alguna cara se descarto (su texto, quiza oculto, pasa a la de reserva).
    pub fn poll(&mut self, now: Instant) -> (Vec<FontRequest>, bool, bool) {
        let (mut retry, mut changed, mut dropped) = (Vec::new(), false, false);
        while let Ok((id, font)) = self.rx.try_recv() {
            let Some(i) = self.faces.iter().position(|f| f.id == id) else { continue };
            let fits = font.as_ref().is_some_and(|f| self.bytes + f.data_bytes() <= FONT_BUDGET);
            let Some(font) = font.filter(|_| fits) else {
                retry.extend(self.start(i, now));
                dropped |= matches!(self.faces[i].state, State::Failed);
                continue;
            };
            let f = &mut self.faces[i];
            let late = match (&f.state, f.rule.display) {
                (State::Loading { since }, FontDisplay::Fallback) => now - *since > LONG_BLOCK + SHORT_BLOCK,
                (State::Loading { since }, FontDisplay::Optional) => now - *since > SHORT_BLOCK,
                _ => false,
            };
            if late {
                f.state = State::Failed;
                dropped = true;
                continue;
            }
            let m = font.style();
            let info = FaceInfo {
                file: 0,
                index: 0,
                family: String::new(),
                families: Vec::new(),
                full_name: String::new(),
                postscript_name: String::new(),
                weight: (m.weight, m.weight),
                stretch: (m.stretch, m.stretch),
                style: FontStyle::Normal,
                monospace: m.monospace,
                color: font.has_color_glyphs(),
                variable: font.is_variable(),
                unicode_ranges: [0; 4],
                system: None,
            };
            self.bytes += font.data_bytes();
            let info = describe(info, &f.rule, Some(&font));
            f.state = State::Ready { info: Box::new(info), data: Some(font.data().clone()), key: rsm_text::font::fresh_key() };
            changed = true;
        }
        (retry, changed, dropped)
    }

    /// Base de fuentes con las del sistema y las que ya llegaron.
    pub fn database(&mut self, budget: usize) -> Arc<FontDb> {
        let mut faces = self.base.faces().to_vec();
        let mut files = HashMap::new();
        for (i, f) in faces.iter().enumerate() {
            files.entry(f.file).or_insert(i as u32);
        }
        let mut web = Vec::new();
        let mut keys = Vec::new();
        // Entre caras iguales gana la primera: delante, la que cubre las letras corrientes.
        let mut ready: Vec<&Face> = self.faces.iter().filter(|f| !f.hidden && matches!(f.state, State::Ready { .. })).collect();
        ready.sort_by_key(|f| {
            let r = &f.rule.unicode_range;
            !(r.is_empty() || r.iter().any(|r| (r.0..=r.1).contains(&0x61)))
        });
        for f in ready {
            let State::Ready { info, data, key } = &f.state else { continue };
            let mut info = (**info).clone();
            if let Some(d) = data {
                info.file = WEB_FILE + web.len() as u32;
                web.push(d.clone());
            }
            keys.push((faces.len() as u32, *key));
            faces.push(info);
        }
        let source = PageSource { base: self.base.clone(), faces: files, web };
        let mut db = FontDb::new(faces, Arc::new(source), budget);
        // Cada cara lleva su clave en la fuente que abre: los tramos ya formados con una base
        // anterior (donde la cara tenia otro id) siguen pintando sus propios glifos.
        for (face, key) in keys {
            db.set_face_key(face, key);
        }
        Arc::new(db)
    }

    /// El texto con esta fuente aun no se muestra porque la suya esta en plazo de llegar.
    pub fn hides(&self, font: &CssFont, now: Instant) -> bool {
        if self.faces.is_empty() {
            return false;
        }
        for f in font.font_family.iter() {
            let FontFamily::Named(n) = f else { return false };
            let name = n.trim().to_lowercase();
            let Some(list) = self.by_family.get(&name) else {
                if self.base.family_faces(&name).is_empty() {
                    continue;
                }
                return false;
            };
            for i in self.best(list, font) {
                match &self.faces[i].state {
                    State::Ready { .. } => return false,
                    State::Loading { since } if now < *since + block(self.faces[i].rule.display) => return true,
                    _ => {}
                }
            }
        }
        false
    }

    /// Proximo final de un plazo de bloqueo.
    pub fn next_due(&self, now: Instant) -> Option<Instant> {
        let ends = self.faces.iter().filter_map(|f| match f.state {
            State::Loading { since } => Some(since + block(f.rule.display)),
            _ => None,
        });
        ends.filter(|t| *t > now).min()
    }

    pub fn loading(&self) -> bool {
        self.faces.iter().any(|f| matches!(f.state, State::Loading { .. }))
    }

    /// Hay reglas nuevas que aun no se han contrastado con el texto.
    pub fn take_stale(&mut self) -> bool {
        std::mem::take(&mut self.stale)
    }

    pub fn memory(&self) -> usize {
        self.bytes + self.faces.iter().map(|f| f.buf.capacity()).sum::<usize>()
    }
}

fn block(d: FontDisplay) -> Duration {
    match d {
        FontDisplay::Auto | FontDisplay::Block => LONG_BLOCK,
        FontDisplay::Swap => Duration::ZERO,
        FontDisplay::Fallback | FontDisplay::Optional => SHORT_BLOCK,
    }
}

/// Datos de la cara segun los descriptores de la regla, que mandan sobre los del archivo.
fn describe(info: FaceInfo, r: &FontFaceRule, font: Option<&Font>) -> FaceInfo {
    // Sin el descriptor (`auto`), una fuente variable ofrece todo su eje, como en Chrome.
    let range = |name: &str, tag: &[u8; 4], ruled: (f32, f32)| {
        let declared = r.descriptors.iter().any(|(n, v)| n.eq_ignore_ascii_case(name) && !v.trim().eq_ignore_ascii_case("auto"));
        let axis = font.and_then(|f| f.axes().iter().find(|a| a.tag == rsm_text::Tag(*tag)));
        axis.filter(|_| !declared).map_or(ruled, |a| (a.min, a.max))
    };
    FaceInfo {
        family: r.family.to_string(),
        families: vec![r.family.to_string()],
        full_name: String::new(),
        postscript_name: String::new(),
        weight: range("font-weight", b"wght", r.weight),
        stretch: range("font-stretch", b"wdth", r.stretch),
        style: match r.style {
            rsm_css::values::FontStyle::Normal => FontStyle::Normal,
            rsm_css::values::FontStyle::Italic => FontStyle::Italic,
            rsm_css::values::FontStyle::Oblique(_) => FontStyle::Oblique,
        },
        system: None,
        ..info
    }
}

/// Lo que `FontFace` muestra de una regla: los descriptores como se escribieron (como Chrome) y el
/// rango de caracteres ya normalizado.
pub(crate) fn entry(rule: &Rc<FontFaceRule>, key: u32, status: &'static str) -> rsm_webapi::FontFaceEntry {
    let desc = |name: &str, default: &str| {
        rule.descriptors.iter().rev().find(|d| d.0.eq_ignore_ascii_case(name)).map_or(default.to_string(), |d| d.1.trim().to_string())
    };
    let range = if rule.unicode_range.is_empty() {
        "U+0-10FFFF".to_string()
    } else {
        let one = |&(a, b): &(u32, u32)| if a == b { format!("U+{a:X}") } else { format!("U+{a:X}-{b:X}") };
        rule.unicode_range.iter().map(one).collect::<Vec<_>>().join(", ")
    };
    rsm_webapi::FontFaceEntry {
        key: key as usize,
        family: rule.family.trim().to_string(),
        style: desc("font-style", "normal"),
        weight: desc("font-weight", "normal"),
        stretch: desc("font-stretch", "normal"),
        unicode_range: range,
        display: desc("font-display", "auto"),
        feature_settings: desc("font-feature-settings", "normal"),
        status,
    }
}
