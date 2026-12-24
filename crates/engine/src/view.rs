//! Estado visual de un documento: estilos, layout, recursos graficos, interaccion y pintura.
//!
//! No posee el documento: lo recibe en cada llamada, igual que el trait `Host` de los scripts,
//! que podra responder sus consultas con esta misma estructura.

use crate::anim::Animations;
use crate::compose::{OwnWheel, Space};
use crate::controls;

use crate::fonts::{FontRequest, WebFonts};
use crate::forms::{Forms, Kind};
use crate::host::{FrameFocus, Priority, Waker};
use crate::images::{Images, Status};
use crate::limits::*;
use crate::paint::Canvas;
use crate::selection::{Find, Selection};
use crate::svg;
use crate::util::{self, trim};
use rsm_css::values::{Content, ContentItem, FieldSizing, Size, Transform, UrlRef};
use rsm_css::{
    ComputedStyle, DeclarationBlock, Device, ElementState, LengthPercentage, MediaList, ParseOptions, PropertyValue, PseudoElement, StateFlags, StyleEngine,
    StyleSheet,
};
use rsm_dom::{Document, Namespace, NodeId};
use rsm_layout::{Anchor, DefaultText, Layout, NaturalSize, ReplacedContent, ShaperMetrics, StyleChange, WrappedHeight};
use rsm_text::{FontDb, TextShaper};
use rsm_url::Url;
use rsm_webapi::{CssAnimation, CssControl, CssKeyframe};
use std::cell::{Ref, RefCell};
use std::collections::{HashMap, HashSet};
use std::rc::Rc;
use std::sync::Arc;
use std::time::{Duration, Instant};

/// Estilos de elementos sin caja que se guardan como mucho.
const MAX_UNRENDERED: usize = 8192;

/// La clave de una imagen por pedir, con su `crossorigin`, su `referrerpolicy` y la prioridad que
/// le da la pagina.
type WantedImage = (Rc<str>, Option<String>, Option<String>, Priority);

/// Presupuesto de la cache de formas de palabras.
const SHAPE_CACHE: usize = 2 << 20;
/// La de la vista de un documento en blanco: puede haber muchas.
pub(crate) const FRAME_SHAPE_CACHE: usize = 128 << 10;
/// Presupuesto de fuentes del sistema abiertas por la base propia de una pagina; los datos son
/// compartidos con la del proceso.
const PAGE_FONT_BUDGET: usize = 48 << 20;
/// Distancia al viewport a la que se cargan las imagenes diferidas.
const LAZY_MARGIN: f32 = 1250.0;
/// Elementos restilados que se apuntan para buscar imagenes; con mas se recorre el documento.
const MAX_IMAGE_SCAN: usize = 20_000;
/// Animaciones de scripts en espera de una pasada de estilos como mucho.
const MAX_PENDING_ANIMATIONS: usize = 1024;
/// A partir de cuantas cajas a la espera se miran las que ya salieron del documento.
const PRUNE_MOVED_BOXES: usize = 1024;

/// Cajas desplazadas a la espera de su aviso, en orden de llegada y sin repetir. Caben todas
/// las del documento: cada una lo recibe.
#[derive(Default)]
pub(crate) struct MovedBoxes {
    order: Vec<NodeId>,
    seen: HashSet<NodeId>,
    prune_at: usize,
}

impl MovedBoxes {
    pub(crate) fn push(&mut self, doc: &Document, n: NodeId) {
        if !self.seen.insert(n) {
            return;
        }
        self.order.push(n);
        // Sin fotogramas (una pestana oculta) lo que ya no esta no se acumula.
        if self.order.len() >= self.prune_at.max(PRUNE_MOVED_BOXES) {
            self.order.retain(|n| doc.is_connected(*n));
            self.seen = self.order.iter().copied().collect();
            self.prune_at = self.order.len() * 2;
        }
    }
    pub(crate) fn take(&mut self) -> Vec<NodeId> {
        self.seen.clear();
        std::mem::take(&mut self.order)
    }
    pub(crate) fn is_empty(&self) -> bool {
        self.order.is_empty()
    }
}

/// Entorno de la pagina.
#[derive(Clone)]
pub(crate) struct Env {
    pub width: u32,
    pub height: u32,
    pub scale: f32,
    pub zoom: f32,
    pub visible: bool,
    pub dark: bool,
    pub reduced_motion: bool,
    pub fonts: Arc<FontDb>,
    pub waker: Waker,
    /// El documento ejecuta scripts (`@media (scripting)`).
    pub scripting: bool,
    /// Un compositor del anfitrion desplaza el documento (ver [`crate::compose`]).
    pub composited: bool,
    /// La pagina es un marco dentro de otra: su lienzo no tiene fondo propio.
    pub subframe: bool,
    /// La ventana del sistema no esta delante.
    pub window_behind: bool,
    /// Donde esta el foco de la pestana, segun el anfitrion.
    pub frame_focus: FrameFocus,
    /// Marco de otro origen que la pestana, o dentro de uno: `autofocus` no vale.
    pub autofocus_denied: bool,
    /// Marco con `scrolling="no"`: el viewport no tiene barras.
    pub no_scrollbars: bool,
    /// Reproducir sin gesto del usuario (ver [`crate::Page::allow_autoplay`]).
    pub autoplay: bool,
    /// `marginwidth` y `marginheight` del elemento del marco (ver [`crate::FrameOptions`]).
    pub frame_margin: (Option<u32>, Option<u32>),
    /// Lo que el `sandbox` del documento le quita (ver [`crate::Page::set_sandbox`]).
    pub opaque_origin: bool,
    pub forms_blocked: bool,
    pub sandbox_navigation: Option<(bool, bool)>,
    /// Formatos de medios que el sistema decodifica, si ya se sabe.
    pub formats: Option<rsm_media::mime::Formats>,
    /// El anfitrion compone los videos por debajo de la pagina ([`crate::compose::VideoLayer`]).
    pub video_overlay: bool,
    /// El anfitrion compone la imagen de los lienzos WebGL ([`crate::Page::set_gl_overlay`]).
    pub gl_overlay: bool,
    /// Pantalla y ventana reales del navegador, si las dio ([`crate::Page::set_screen`]).
    pub screen: Option<rsm_webapi::ScreenInfo>,
}

impl Env {
    /// El documento tiene el foco: la ventana del sistema esta delante y el foco de la pestana
    /// esta en el o en sus marcos.
    pub fn has_focus(&self) -> bool {
        !self.window_behind && self.frame_focus != FrameFocus::Elsewhere
    }
}

impl Env {
    /// Pixeles fisicos por px CSS.
    pub fn px(&self) -> f32 {
        (self.scale * self.zoom).clamp(0.1, 40.0)
    }
    pub fn css_size(&self) -> (f32, f32) {
        (self.width as f32 / self.px(), self.height as f32 / self.px())
    }
}

/// Imagen de un elemento.
#[derive(Clone)]
pub(crate) struct NodeImage {
    pub key: Rc<str>,
    /// Pixeles de imagen por px CSS.
    pub density: f32,
    /// La que la sustituira cuando llegue, con su densidad.
    pub next: Option<(Rc<str>, f32)>,
}

/// Lo que comparten la vista y el layout.
pub(crate) struct Shared {
    pub images: RefCell<Images>,
    pub nodes: RefCell<HashMap<NodeId, NodeImage>>,
    /// `<img>` que un script cambio y aun no se han revisado.
    pub dirty_images: RefCell<HashSet<NodeId>>,
    pub forms: RefCell<Forms>,
    pub media: RefCell<crate::media::Medias>,
    /// Estilos de los trozos de los subtitulos, de una pasada de estilo.
    pub cue_styles: RefCell<crate::cues::Styles>,
    /// Archivos SVG de los que se toman iconos.
    pub sprites: RefCell<crate::svg::sprites::Sprites>,
    /// Contenido actual de cada `<canvas>` con contexto.
    pub canvases: RefCell<HashMap<NodeId, Arc<rsm_gfx::Image>>>,
    /// `<canvas>` cuya imagen compone el anfitrion como una capa, si se puede abrir su hueco.
    pub gl_layers: RefCell<HashMap<NodeId, rsm_webapi::CanvasLayer>>,
    /// De esos, los que no pudieron abrir su hueco en el ultimo pintado (y aun no se dijo).
    pub gl_refused: RefCell<Vec<NodeId>>,
    pub shaper: RefCell<Rc<TextShaper>>,
    pub field_texts: RefCell<crate::controls::FieldTexts>,
    base: RefCell<Url>,
    urls: RefCell<HashMap<UrlRef, Option<Rc<str>>>>,
}

impl Shared {
    pub fn shaper(&self) -> Rc<TextShaper> {
        self.shaper.borrow().clone()
    }

    /// URL base del documento.
    pub fn base(&self) -> Url {
        self.base.borrow().clone()
    }

    /// URL absoluta de un `url()`. `None` si no es valida o solo es un fragmento.
    pub fn resolve(&self, u: &UrlRef) -> Option<Rc<str>> {
        if let Some(r) = self.urls.borrow().get(u) {
            return r.clone();
        }
        let s = trim(&u.url);
        let r = (!s.is_empty() && !s.starts_with('#'))
            .then(|| {
                let own = u.base.as_ref().and_then(|b| Url::parse(b).ok());
                let mut url = own.as_ref().unwrap_or(&self.base.borrow()).join(s).ok()?;
                url.set_fragment(None);
                allowed(&url).then(|| Rc::from(url.as_str()))
            })
            .flatten();
        let mut map = self.urls.borrow_mut();
        if map.len() > MAX_IMAGES {
            map.clear();
        }
        map.insert(u.clone(), r.clone());
        r
    }

    /// Imagen de un elemento y su tamano natural en px CSS.
    pub fn node_image(&self, n: NodeId) -> Option<(NodeImage, Status, Option<NaturalSize>)> {
        let i = self.nodes.borrow().get(&n)?.clone();
        let (status, size) = self.images.borrow().info(&i.key)?;
        let size = size.map(|s| NaturalSize {
            width: s.width.map(|w| w / i.density),
            height: s.height.map(|h| h / i.density),
            aspect_ratio: s.ratio,
            ..NaturalSize::default()
        });
        Some((i, status, size))
    }
}

/// Esquemas de los que se cargan subrecursos.
pub(crate) fn allowed(u: &Url) -> bool {
    matches!(u.scheme(), "http" | "https" | "data") && u.as_str().len() <= MAX_URL
}

impl ReplacedContent for Shared {
    fn default_text(&self, what: DefaultText) -> &'static str {
        match what {
            DefaultText::Submit => rsm_strings::SUBMIT_BUTTON.get(),
            DefaultText::Reset => rsm_strings::RESET_BUTTON.get(),
            DefaultText::Summary => rsm_strings::DETAILS_SUMMARY.get(),
        }
    }

    fn natural_size(&self, doc: &Document, n: NodeId, style: &ComputedStyle) -> Option<NaturalSize> {
        let e = doc.element(n)?;
        if e.namespace == Namespace::Svg {
            let s = svg::natural_size(doc, n);
            return Some(NaturalSize { width: s.width, height: s.height, aspect_ratio: s.ratio, ..NaturalSize::default() });
        }
        // Reglas de HTML para enteros no negativos: los digitos del principio (`64px` es 64).
        let dim = |a: &str, d: f32| {
            e.attr(a)
                .map(|v| v.trim_start_matches(['\t', '\n', '\u{c}', '\r', ' ']).trim_start_matches('+'))
                .and_then(|v| v[..v.bytes().take_while(u8::is_ascii_digit).count()].parse::<u64>().ok())
                .map_or(d, |v| v.min(32_767) as f32)
        };
        match &*e.name.as_str() {
            "canvas" => Some(NaturalSize::fixed(dim("width", 300.0), dim("height", 150.0))),
            "iframe" | "frame" => Some(NaturalSize::control(300.0, 150.0, None)),
            "audio" => Some(NaturalSize::control(300.0, 54.0, None)),
            "video" if self.media.borrow().size(n).is_some() => self.media.borrow().size(n).map(|(w, h)| NaturalSize::fixed(w as f32, h as f32)),
            "video" => Some(self.node_image(n).and_then(|i| i.2).unwrap_or(NaturalSize::fixed(300.0, 150.0))),
            // Un PDF es un marco del visor. Lo demas, sin complementos ni documentos anidados: una
            // imagen o su contenido alternativo (tambien mientras llega o si falla).
            "object" | "embed" if crate::frames::is_pdf_embed(e) => Some(NaturalSize::control(dim("width", 300.0), dim("height", 150.0), None)),
            "object" => match self.node_image(n) {
                Some((_, Status::Ready, Some(size))) => Some(size),
                _ => None,
            },
            "embed" => None,
            "img" => Some(match self.node_image(n) {
                Some((_, Status::Ready | Status::Loading, Some(size))) => size,
                Some((_, Status::Loading, None)) => NaturalSize::fixed(0.0, 0.0),
                _ => controls::broken_size(&self.shaper(), style, e.attr("alt")),
            }),
            _ => {
                let forms = self.forms.borrow();
                if forms.kind(n) == Some(Kind::ImageButton) {
                    return self.node_image(n).and_then(|i| i.2).or(Some(NaturalSize::fixed(0.0, 0.0)));
                }
                controls::natural_size(doc, n, style, &self.shaper(), &forms)
            }
        }
    }

    fn content_size(&self, doc: &Document, n: NodeId, style: &ComputedStyle, hint: Option<&ComputedStyle>) -> Option<(NaturalSize, Option<WrappedHeight>)> {
        controls::content_size(doc, n, style, hint, &self.shaper(), &self.forms.borrow())
    }

    fn image_size(&self, u: &UrlRef) -> Option<NaturalSize> {
        let (_, size) = self.images.borrow().info(&self.resolve(u)?)?;
        let s = size?;
        Some(NaturalSize { width: s.width, height: s.height, aspect_ratio: s.ratio, ..NaturalSize::default() })
    }
}

/// Estado de interaccion de los elementos.
#[derive(Default)]
pub(crate) struct Ui {
    pub hover: Vec<NodeId>,
    pub active: Vec<NodeId>,
    pub focus: Option<NodeId>,
    /// El foco se muestra con su contorno: llego con el teclado o es un campo de texto.
    pub focus_visible: bool,
    /// La ventana tiene el foco.
    pub window_focus: bool,
    pub target: Option<NodeId>,
    pub visited: HashSet<NodeId>,
    pub caret_on: bool,
    /// Editable con el teclado (`contenteditable` o `designMode`), para pintar su cursor.
    pub edit_host: Option<NodeId>,
    /// Dialogos modales y popovers abiertos (`:modal`, `:popover-open`; capa superior), segun
    /// los scripts, con el numero de su ultima entrada.
    pub layer: HashMap<NodeId, (StateFlags, u32)>,
    /// Elementos a pantalla completa, en orden de entrada.
    pub fullscreen: Vec<NodeId>,
    /// Elemento que tiene el puntero bloqueado: el raton va a el sin mirar lo que hay debajo.
    pub pointer_lock: Option<NodeId>,
    /// El video que esta en la ventana flotante.
    pub pip: Option<NodeId>,
    /// Cuando entro en la capa superior cada elemento que esta en ella (dialogo modal, popover
    /// o pantalla completa): el ultimo se pinta encima.
    pub layer_order: HashMap<NodeId, u32>,
    pub layer_next: u32,
}

impl Ui {
    /// `n` entra en la capa superior (o vuelve a quedar encima).
    fn enter_layer(&mut self, n: NodeId) {
        self.layer_next = self.layer_next.saturating_add(1);
        self.layer_order.insert(n, self.layer_next);
    }
}

pub(crate) struct State<'a> {
    ui: &'a Ui,
    forms: Ref<'a, Forms>,
    doc: &'a Document,
    /// El foco y sus ancestros: pocos, y se consulta por cada elemento.
    within: Vec<NodeId>,
}

impl ElementState for State<'_> {
    fn state(&self, n: NodeId) -> StateFlags {
        let ui = self.ui;
        let mut f = self.forms.flags(self.doc, n);
        let mut on = |c: bool, b: StateFlags| {
            if c {
                f = f | b;
            }
        };
        on(ui.hover.contains(&n), StateFlags::HOVER);
        on(ui.active.contains(&n), StateFlags::ACTIVE);
        on(ui.target == Some(n), StateFlags::TARGET);
        on(ui.visited.contains(&n), StateFlags::VISITED);
        if let Some(&(flags, _)) = ui.layer.get(&n) {
            on(true, flags);
        }
        on(ui.fullscreen.contains(&n), StateFlags::FULLSCREEN | StateFlags::MODAL);
        on(ui.pip == Some(n), StateFlags::PICTURE_IN_PICTURE);
        on(self.within.contains(&n), StateFlags::FOCUS_WITHIN);
        on(!self.doc.is_defined(n), StateFlags::UNDEFINED);
        if ui.focus == Some(n) {
            on(true, StateFlags::FOCUS);
            on(ui.focus_visible, StateFlags::FOCUS_VISIBLE);
        }
        f
    }

    fn top_layer_order(&self, n: NodeId) -> u32 {
        self.ui.layer_order.get(&n).copied().unwrap_or(0)
    }
}

pub(crate) fn state<'a>(ui: &'a Ui, shared: &'a Shared, doc: &'a Document) -> State<'a> {
    let within = ui.focus.into_iter().flat_map(|n| std::iter::once(n).chain(doc.ancestors(n))).collect();
    State { ui, forms: shared.forms.borrow(), doc, within }
}

/// Desplazamiento suave en curso.
struct Glide {
    node: NodeId,
    from: (f32, f32),
    to: (f32, f32),
    start: Instant,
    time: Duration,
}

/// Hoja de estilo del documento, en orden.
pub(crate) struct SheetSlot {
    pub id: Option<rsm_css::SheetId>,
    pub loading: bool,
    /// Retiene el primer pintado mientras carga: su `media` vale para esta pantalla.
    pub blocking: bool,
    /// La puso el analizador y aplica a esta pantalla: mientras carga, sus scripts esperan.
    pub holds_scripts: bool,
    /// `<style>` o `<link>` del que sale.
    pub owner: Option<NodeId>,
    pub href: Option<String>,
    pub media: Option<String>,
    /// Resumen del contenido, si la hoja se creo en cuanto un script cambio su `<style>`.
    pub source: Option<u64>,
    /// Hoja cargada de un `<link>` de un arbol de sombra: solo vale dentro de el, asi que no
    /// esta entre las del documento (`id` es `None`).
    pub scoped: Option<Rc<StyleSheet>>,
}

/// Lo que tarda el desplazamiento hasta una posicion de `scroll-snap`.
const SNAP_GLIDE: Duration = Duration::from_millis(250);

pub(crate) struct View {
    pub env: Env,
    /// Hojas del documento: las ven los scripts por su posicion.
    pub slots: Vec<SheetSlot>,
    /// Elemento raiz en la ultima puesta al dia.
    pub root: Option<NodeId>,
    pub styles: StyleEngine,
    pub layout: Layout,
    pub shared: Rc<Shared>,
    pub fonts: WebFonts,
    pub ui: Ui,
    pub anims: Animations,
    /// Animaciones de `element.animate()` que aun no han entrado en [`Self::anims`]: entran con la
    /// siguiente pasada de estilos, con el instante en que se pidieron. Resolver sus fotogramas
    /// en el acto obligaba a estilos y layout en cada llamada.
    pending_anims: Vec<(NodeId, u64, rsm_webapi::ScriptAnimation, Instant)>,
    pub selection: Option<Selection>,
    /// Se quito porque sus nodos salieron del arbol: la de la ventana, si la hay, sigue valiendo.
    pub selection_dropped: bool,
    /// Columna que persigue `Selection.modify` al moverse por lineas: (foco, x).
    pub(crate) script_goal: Option<((NodeId, u32), f32)>,
    pub find: Find,
    pub canvas: Canvas,
    /// Lista desplegada abierta.
    pub popup: Option<crate::controls::Popup>,
    /// Aviso de validacion junto a un control.
    pub bubble: Option<(NodeId, String)>,
    /// Imagenes y fuentes que hay que pedir.
    /// Imagenes por pedir.
    pub want_images: Vec<WantedImage>,
    pub want_fonts: Vec<FontRequest>,
    /// Los estilos pueden haber cambiado.
    dirty: bool,
    /// Solo cambio el instante de las animaciones.
    animate: bool,
    /// El layout hay que revisarlo aunque no cambien los estilos.
    relayout: bool,
    /// Se recalcularon estilos para leerlos (`flush_style`) y el layout aun no los ha visto.
    style_pending: bool,
    /// Pasadas de layout hechas (para pruebas y diagnostico).
    pub layout_passes: u64,
    /// Veces que se han puesto al dia los observadores de tamano e interseccion.
    pub observer_passes: u64,
    /// Desplazamientos de cajas que no son el documento: cambian lo que ven los observadores.
    pub scroll_gen: u64,
    /// Cajas colocadas de nuevo por esas pasadas (para pruebas y diagnostico).
    pub boxes_laid_out: u64,
    /// Elementos recalculados por las pasadas de estilos (para pruebas y diagnostico).
    pub restyled_elements: u64,
    /// Veces que se leyo de nuevo la hoja de un `<style>` que cambio un script.
    pub style_installs: u64,
    /// Imagenes que un elemento pidio y dejo por otra, ver [`View::image_awaited`].
    pub(crate) left_images: HashSet<Rc<str>>,
    /// Ya hubo una pasada completa: los avisos del DOM sirven de algo.
    pub(crate) laid_out: bool,
    check_fonts: bool,
    /// Caras creadas con `new FontFace(...)`; `true` si estan en `document.fonts`.
    script_faces: Vec<(Rc<rsm_css::FontFaceRule>, bool)>,
    /// `<style>` cuyo texto cambio un script y aun no se ha vuelto a leer: se leen al hacer falta
    /// (estilos, layout, `document.styleSheets`), no en cada nodo de texto que se anade.
    pending_styles: Vec<NodeId>,
    /// Estilos de elementos sin caja que pidio `getComputedStyle`, mientras no cambie nada:
    /// (pasada de estilos, version del documento, estilos).
    unrendered: (u64, u64, HashMap<NodeId, Rc<ComputedStyle>>),
    /// Clave opaca de cada cara que han visto los scripts (un contador, nunca una direccion).
    face_keys: Vec<(std::rc::Weak<rsm_css::FontFaceRule>, u32)>,
    next_face_key: u32,
    /// La pasada en curso la pidio un script: ver [`View::flush_for_script`].
    script_flush: bool,
    /// Cuenta los cambios de estilo, para las caches de pintura.
    pub style_gen: u64,
    /// Cuenta los cambios de desplazamiento (del documento o de una caja).
    pub scrolls: u64,
    /// Elementos restilados desde que se buscaron las imagenes de los estilos; `None`: hay que
    /// mirarlos todos (al empezar, tras una pasada completa o si son demasiados).
    images_due: Option<Vec<NodeId>>,
    /// Elementos cuyas imagenes de estilo se revisaron en la ultima busqueda (para las pruebas).
    pub images_checked: usize,
    /// Estilos de lo que muestran los `<use>` sin tener caja, con la pasada y la version del
    /// documento con que se calcularon.
    pub svg_hidden: ((u64, u64), crate::svg::Hidden),
    /// `<use>` de SVG del documento, al dia con las inserciones; `None` hasta buscarlos una vez.
    svg_uses: Option<Vec<NodeId>>,
    /// Salieron nodos desde la ultima pasada: alguno podia estar animado.
    nodes_removed: bool,
    /// Se quitaron nodos y falta mirar si con ellos se fue alguna hoja.
    sheets_to_check: bool,
    /// Desplazamientos que no son cero, para conservarlos al cambiar de fuentes.
    scrolled: HashMap<NodeId, (f32, f32)>,
    glides: Vec<Glide>,
    /// El viewport se movio y aun no se dio su `scroll` (lo usan los documentos de dentro).
    pub(crate) root_moved: bool,
    /// Un script movio el documento: su `scroll` se da aunque luego volviera a donde estaba.
    pub(crate) root_scripted: bool,
    /// Cajas y campos cuyo contenido se ha desplazado: les toca `scroll` en el proximo fotograma.
    pub(crate) moved_boxes: MovedBoxes,
    /// Las que aun esperan su `scrollend` (la raiz es el documento).
    pub(crate) scroll_ends: MovedBoxes,
    /// Un gesto (panel tactil, el compositor) movio algo desde el ultimo fotograma...
    pub(crate) scroll_gesture: bool,
    /// ...y hasta entonces puede seguir: `scrollend` espera.
    pub(crate) scroll_hold: Option<Instant>,
    hidden_since: Option<Instant>,
    /// Hojas de los arboles de sombra.
    shadow: crate::shadow::ShadowSheets,
    /// Politicas de la CSP que rigen los `<style>` (ver [`View::style_allowed`]); vacio si
    /// ninguna los restringe.
    pub(crate) style_csp: Vec<rsm_webapi::CspPolicy>,
    /// `<style>` de los arboles de sombra que juzgo el documento (por su nonce y su texto), y los
    /// que esperan a que los juzgue (ver `Doc::judge_shadow_styles`).
    pub(crate) style_verdicts: HashMap<u64, bool>,
    pub(crate) shadow_pending: Vec<(u64, String, String)>,
    /// Elementos con oyentes de la rueda que pueden cancelarla.
    pub wheel_blockers: Vec<Option<NodeId>>,
    /// Destino de la ultima animacion pedida al compositor y cuando acaba.
    goal: Option<((f32, f32), Instant)>,
    /// Vistas de los documentos en blanco de los marcos, por su elemento y con la marca de cada
    /// documento (ver `script/frameview.rs`).
    pub(crate) frames: HashMap<NodeId, (u32, Box<View>)>,
    pub(crate) blank: crate::paint::blankframe::Blank,
    /// En la vista de un documento en blanco: su estado de entrada mientras no se atiende.
    pub(crate) frame_input: Option<Box<crate::input::InputState>>,
}

fn device(env: &Env, shaper: &Rc<TextShaper>) -> Device {
    let (width, height) = env.css_size();
    Device {
        width,
        height,
        // `device-width` y `device-height` son las de `screen` (px CSS).
        screen_width: env.screen.map_or(width.max(1280.0), |s| (s.screen.width as f32 / env.px()).round().max(1.0)),
        screen_height: env.screen.map_or(height.max(720.0), |s| (s.screen.height as f32 / env.px()).round().max(1.0)),
        dppx: env.px(),
        prefers_dark: env.dark,
        prefers_reduced_motion: env.reduced_motion,
        scripting: env.scripting,
        font_metrics: Some(Rc::new(ShaperMetrics(shaper.clone()))),
        scrollbar_width: if env.no_scrollbars { 0.0 } else { 15.0 / env.zoom.max(0.1) },
        ..Device::default()
    }
}

/// El motor de estilos de una pagina, que resuelve las URL contra la del documento.
fn styles(device: Device, shared: &Rc<Shared>) -> StyleEngine {
    let mut styles = StyleEngine::new(device);
    let shared = Rc::downgrade(shared);
    styles.set_url_resolver(rsm_css::UrlResolver(Rc::new(move |url, sheet| {
        let document = shared.upgrade()?.base();
        let sheet = sheet.and_then(|b| Url::parse(b).ok());
        Some(sheet.as_ref().unwrap_or(&document).join(trim(url)).ok()?.as_str().to_string())
    })));
    styles
}

impl View {
    pub fn new(env: Env, base: &Url) -> Self {
        Self::with_shape_cache(env, base, SHAPE_CACHE)
    }

    pub(crate) fn with_shape_cache(env: Env, base: &Url, cache: usize) -> Self {
        let shaper = Rc::new(TextShaper::new(env.fonts.clone(), cache));
        let shared = Rc::new(Shared {
            images: RefCell::new(Images::new(env.fonts.clone(), env.waker.clone(), env.visible)),
            nodes: RefCell::default(),
            dirty_images: RefCell::default(),
            forms: RefCell::new(Forms::with_pattern_test(rsm_js::pattern_matches)),
            cue_styles: Default::default(),
            media: {
                let mut media = crate::media::Medias::new(env.formats.clone());
                media.activated = env.autoplay;
                RefCell::new(media)
            },
            sprites: RefCell::default(),
            canvases: RefCell::default(),
            gl_layers: RefCell::default(),
            gl_refused: RefCell::default(),
            field_texts: RefCell::default(),
            shaper: RefCell::new(shaper.clone()),
            base: RefCell::new(base.clone()),
            urls: RefCell::default(),
        });
        let mut v = Self {
            slots: Vec::new(),
            root: None,
            styles: styles(device(&env, &shaper), &shared),
            layout: Layout::new(shaper, shared.clone()),
            fonts: WebFonts::new(env.fonts.clone(), env.waker.clone()),
            shared,
            ui: Ui { window_focus: env.has_focus(), caret_on: true, ..Ui::default() },
            anims: Animations::default(),
            pending_anims: Vec::new(),
            selection: None,
            selection_dropped: false,
            script_goal: None,
            find: Find::default(),
            canvas: Canvas::default(),
            popup: None,
            bubble: None,
            want_images: Vec::new(),
            want_fonts: Vec::new(),
            dirty: true,
            animate: false,
            relayout: true,
            style_pending: false,
            layout_passes: 0,
            observer_passes: 0,
            scroll_gen: 0,
            boxes_laid_out: 0,
            restyled_elements: 0,
            style_installs: 0,
            left_images: HashSet::new(),
            laid_out: false,
            check_fonts: true,
            script_faces: Vec::new(),
            pending_styles: Vec::new(),
            unrendered: (0, 0, HashMap::new()),
            face_keys: Vec::new(),
            next_face_key: 0,
            script_flush: false,
            style_gen: 0,
            scrolls: 0,
            images_due: None,
            images_checked: 0,
            svg_hidden: ((u64::MAX, 0), Default::default()),
            svg_uses: None,
            nodes_removed: false,
            sheets_to_check: false,
            scrolled: HashMap::new(),
            glides: Vec::new(),
            root_moved: false,
            root_scripted: false,
            moved_boxes: MovedBoxes::default(),
            scroll_ends: MovedBoxes::default(),
            scroll_gesture: false,
            scroll_hold: None,
            hidden_since: (!env.visible).then(Instant::now),
            shadow: Default::default(),
            style_csp: Vec::new(),
            style_verdicts: HashMap::new(),
            shadow_pending: Vec::new(),
            wheel_blockers: Vec::new(),
            goal: None,
            frames: HashMap::new(),
            blank: Default::default(),
            frame_input: None,
            env,
        };
        v.size_layout();
        v.frame_margin();
        v
    }

    /// Los margenes que da el elemento del marco al `body`: por encima de la hoja del agente de
    /// usuario y por debajo de las del documento, como si los llevara el propio `body`.
    fn frame_margin(&mut self) {
        let (w, h) = self.env.frame_margin;
        let css: String = [("left", w), ("right", w), ("top", h), ("bottom", h)]
            .iter()
            .filter_map(|(side, m)| m.map(|m| format!("margin-{side}:{}px;", m.min(10_000))))
            .collect();
        if !css.is_empty() {
            let sheet = rsm_css::StyleSheet::parse(&format!("body{{{css}}}"), ParseOptions::default());
            self.styles.add_sheet(Rc::new(sheet), rsm_css::Origin::UserAgent);
        }
    }

    fn size_layout(&mut self) {
        let (w, h) = self.env.css_size();
        self.layout.set_viewport(w, h);
        // Las barras no crecen con el zoom de la pagina.
        self.layout.set_scrollbar_width(15.0 / self.env.zoom.max(0.1));
        self.layout.set_viewport_scrollable(!self.env.no_scrollbars);
        self.relayout = true;
    }

    pub fn set_base(&mut self, base: &Url) {
        *self.shared.base.borrow_mut() = base.clone();
        self.shared.urls.borrow_mut().clear();
    }

    /// Opciones para analizar los atributos y hojas del documento.
    pub fn parse_options(doc: &Document, base: &str) -> ParseOptions {
        ParseOptions { quirks: doc.quirks_mode == rsm_dom::QuirksMode::Quirks, base: Some(base.into()) }
    }

    // --- Entorno ---

    /// Cambio de tamano, escala, zoom o esquema de color.
    pub fn environment_changed(&mut self, env: Env) {
        let moved = env.px() != self.env.px();
        self.env = env;
        let d = device(&self.env, &self.shared.shaper());
        self.styles.set_device(Device { font_metrics: self.styles.device().font_metrics.clone(), ..d });
        // Las unidades de viewport de lo oculto no hacen recalcular nada: fuera.
        self.unrendered.2 = HashMap::new();
        self.size_layout();
        self.dirty = true;
        if moved {
            self.canvas.forget();
        }
    }

    pub fn set_visible(&mut self, visible: bool, now: Instant) {
        self.env.visible = visible;
        self.shared.images.borrow_mut().set_visible(visible);
        match (visible, self.hidden_since) {
            (false, None) => self.hidden_since = Some(now),
            (true, Some(t)) => {
                // Por pasos de 100 us, para que los inicios sigan en la rejilla de los relojes.
                let away = now.saturating_duration_since(t).as_micros() as u64;
                self.anims.shift(Duration::from_micros(away - away % 100));
                self.hidden_since = None;
                self.animate = self.anims.running();
            }
            _ => {}
        }
        if !visible {
            self.canvas.forget();
        }
    }

    /// Pasa a las fuentes web las caras de las hojas y las de los scripts. `true` si cambio alguna
    /// que ya se usaba.
    fn sync_font_rules(&mut self) -> bool {
        let sheets = self.styles.font_faces().into_iter().map(|r| (r, true));
        self.fonts.set_rules(sheets.chain(self.script_faces.iter().cloned()).collect())
    }

    /// Caras de `@font-face` de las hojas y, detras, las de los scripts que estan en
    /// `document.fonts`, como las ordena Chrome.
    pub fn font_faces(&self) -> Vec<Rc<rsm_css::FontFaceRule>> {
        let added = self.script_faces.iter().filter(|f| f.1).map(|f| f.0.clone());
        self.styles.font_faces().into_iter().chain(added).collect()
    }

    /// `new FontFace(familia, origen, descriptores)`: la cara de `@font-face` con ese texto. Su
    /// clave, o `None` si no es valida o ya hay demasiadas.
    pub fn create_font_face(&mut self, doc: &Document, css: &str) -> Option<usize> {
        if self.script_faces.len() >= MAX_SCRIPT_FONT_FACES {
            return None;
        }
        let base = self.shared.base.borrow().as_str().to_string();
        let sheet = rsm_css::StyleSheet::parse(css, Self::parse_options(doc, &base));
        let [rsm_css::CssRule::FontFace(rule)] = &sheet.rules[..] else { return None };
        if rule.sources.is_empty() {
            return None;
        }
        self.script_faces.push((rule.clone(), false));
        Some(self.face_key(rule) as usize)
    }

    /// Clave que ven los scripts para una cara: la misma mientras la cara exista.
    pub(crate) fn face_key(&mut self, rule: &Rc<rsm_css::FontFaceRule>) -> u32 {
        if let Some(k) = self.face_keys.iter().find(|f| f.0.upgrade().is_some_and(|r| Rc::ptr_eq(&r, rule))).map(|f| f.1) {
            return k;
        }
        if self.face_keys.len() >= 256 {
            self.face_keys.retain(|f| f.0.strong_count() > 0);
        }
        self.next_face_key += 1;
        self.face_keys.push((Rc::downgrade(rule), self.next_face_key));
        self.next_face_key
    }

    fn face_rule(&self, key: usize) -> Option<Rc<rsm_css::FontFaceRule>> {
        self.face_keys.iter().find(|f| f.1 as usize == key).and_then(|f| f.0.upgrade())
    }

    /// Estado de una cara (`FontFace.status`).
    pub fn font_face_status(&self, key: usize) -> &'static str {
        self.face_rule(key).map_or("error", |r| self.fonts.status(&r))
    }

    /// Mete o saca de `document.fonts` una cara creada por un script. `false` si no es de un
    /// script o ya estaba asi.
    pub fn add_font_face(&mut self, key: usize, added: bool) -> bool {
        let Some(rule) = self.face_rule(key) else { return false };
        let Some(f) = self.script_faces.iter_mut().find(|f| Rc::ptr_eq(&f.0, &rule) && f.1 != added) else { return false };
        f.1 = added;
        self.check_fonts = true;
        true
    }

    /// `FontFace.load()`: descarga la cara aunque ningun texto la use.
    pub fn load_font_face(&mut self, doc: &Document, key: usize, now: Instant) {
        let Some(rule) = self.face_rule(key) else { return };
        if self.sync_font_rules() {
            self.rebuild_fonts(doc);
        }
        match self.fonts.force(&rule, now) {
            Some(r) => self.want_fonts.push(r),
            None => self.check_fonts = true,
        }
    }

    /// Adopta las fuentes web que ya llegaron. El layout se rehace entero.
    pub fn rebuild_fonts(&mut self, doc: &Document) {
        let shaper = Rc::new(TextShaper::new(self.fonts.database(PAGE_FONT_BUDGET), SHAPE_CACHE));
        *self.shared.shaper.borrow_mut() = shaper.clone();
        let root = self.root_scroll(doc);
        self.styles.set_device(device(&self.env, &shaper));
        self.unrendered.2 = HashMap::new();
        self.layout = Layout::new(shaper, self.shared.clone());
        self.size_layout();
        self.dirty = true;
        self.laid_out = false;
        if root != (0.0, 0.0)
            && let Some(r) = doc.document_element()
        {
            self.scrolled.insert(r, root);
        }
    }

    // --- Avisos del DOM ---

    pub fn node_inserted(&mut self, doc: &Document, n: NodeId) {
        if let Some(uses) = &mut self.svg_uses {
            uses.extend(std::iter::once(n).chain(doc.descendants(n)).filter(|d| crate::svg::needs_hidden_styles(doc, *d)));
            // Un script que los pone y quita sin consultar nada no hace crecer la lista.
            if uses.len() > crate::svg::MAX_TRACKED_USES {
                self.svg_uses = None;
            }
        }
        if !self.laid_out {
            return;
        }
        self.styles.node_inserted(doc, n);
        if let Some(p) = doc.get(n).and_then(|x| x.parent()) {
            self.layout.children_changed(doc, p);
        }
        self.dirty = true;
        // Un nodo de texto no cambia ningun estilo, pero si lo que hay que colocar.
        self.relayout = true;
        self.check_fonts = true;
    }

    pub fn node_removed(&mut self, doc: &Document, parent: NodeId, node: NodeId, prev: Option<NodeId>, next: Option<NodeId>) {
        self.styles.node_removed(doc, parent, node, prev, next);
        self.layout.children_changed(doc, parent);
        self.dirty = true;
        self.relayout = true;
        self.nodes_removed = true;
        self.sheets_to_check = true;
        let gone = |n: &NodeId| !doc.is_connected(*n);
        self.ui.hover.retain(|n| !gone(n));
        self.ui.active.retain(|n| !gone(n));
        if self.ui.focus.as_ref().is_some_and(gone) {
            self.ui.focus = None;
        }
        if self.selection.as_ref().is_some_and(|s| gone(&s.anchor.node) || gone(&s.focus.node)) {
            // Con scripts, la ventana ajusta su rango y la seleccion vuelve de ella.
            self.selection = None;
            self.selection_dropped = true;
        }
        self.shared.forms.borrow_mut().prune(doc);
        self.frames.retain(|n, _| doc.is_connected(*n));
        self.blank.elsewhere.retain(|n| doc.is_connected(*n));
    }

    pub fn attribute_changed(&mut self, doc: &Document, n: NodeId, name: &str, old: Option<&str>) {
        self.styles.attribute_changed(doc, n, name, old);
        // Como en Blink, lo que solo importa al estilo no toca las cajas: si cambia algo de ellas
        // lo ve el layout al comparar estilos, y lo que es solo de pintura no recoloca nada.
        if !style_only_attribute(name) || self.style_pending || self.shown_by_content(n, name) {
            self.layout.node_changed(doc, n);
        }
        // Lo que dicen las primitivas de un filtro, o dibuja una mascara, no tiene caja ni estilo
        // que comparar: sin esto, quien lo cita no se volveria a pintar.
        if doc.element(n).is_some_and(|e| e.namespace == rsm_dom::Namespace::Svg) && self.styles.style(n).is_none() {
            self.canvas.stale = true;
        }
        let tag = doc.element(n).map(|e| e.name.as_str());
        if matches!(tag.as_deref(), Some("input" | "textarea" | "select" | "button")) {
            // `required`, `min`... cambian la validez, que ningun selector de atributo cuenta.
            if self.shared.forms.borrow_mut().refresh(doc, n) {
                self.control_changed(doc, n);
            }
        } else if name == "disabled" && tag.as_deref() == Some("fieldset") {
            let inside: Vec<NodeId> = doc.descendants(n).filter(|c| self.shared.forms.borrow().kind(*c).is_some()).collect();
            for c in inside {
                if self.shared.forms.borrow_mut().refresh(doc, c) {
                    self.control_changed(doc, c);
                }
            }
        }
        self.dirty = true;
    }

    /// El atributo se ve como texto generado (`content: attr(...)`) del elemento o de sus
    /// pseudoelementos.
    fn shown_by_content(&self, n: NodeId, name: &str) -> bool {
        use rsm_css::PseudoElement as P;
        let shows =
            |st: &Rc<ComputedStyle>| matches!(&st.misc.content, Content::Items(i) if i.iter().any(|i| matches!(i, ContentItem::Attr(a, _) if **a == *name)));
        let pseudos = [P::Before, P::After, P::Marker].into_iter().filter_map(|p| self.styles.pseudo_style(n, p));
        self.styles.style(n).into_iter().chain(pseudos).any(|st| shows(&st))
    }

    /// Cambio el texto contenido directamente en `parent`.
    pub fn text_changed(&mut self, doc: &Document, parent: NodeId) {
        if !self.laid_out {
            return;
        }
        self.styles.text_changed(doc, parent);
        self.layout.children_changed(doc, parent);
        for c in doc.children(parent) {
            if doc.get(c).is_some_and(|x| x.as_text().is_some()) {
                self.layout.node_changed(doc, c);
            }
        }
        self.dirty = true;
        self.relayout = true;
        self.check_fonts = true;
    }

    /// El parser anadio contenido (quiza solo texto) al final de `n`.
    pub fn content_appended(&mut self, doc: &Document, n: NodeId) {
        if !self.laid_out {
            return;
        }
        self.layout.children_changed(doc, n);
        if let Some(t) = doc.get(n).and_then(|x| x.last_child()).filter(|c| doc.get(*c).is_some_and(|x| x.as_text().is_some())) {
            self.layout.node_changed(doc, t);
        }
        self.styles.text_changed(doc, n);
        self.dirty = true;
        self.relayout = true;
        self.check_fonts = true;
    }

    /// El contenido reemplazado de un elemento cambio de tamano.
    pub fn content_resized(&mut self, doc: &Document, n: NodeId) {
        self.layout.node_changed(doc, n);
        self.relayout = true;
    }

    /// Llego una imagen que puede ser un fondo.
    pub fn layout_images_changed(&mut self) {
        self.canvas.stale = true;
    }

    /// Cambiaron las hojas de estilo.
    /// Texto de un `<style>` de CSS, su `media` y un resumen de ambos.
    fn style_source(doc: &Document, n: NodeId) -> Option<(String, Option<String>, u64)> {
        use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
        let e = doc.element(n).filter(|e| e.is_style() && doc.is_connected(n))?;
        if !e.attr("type").is_none_or(|t| matches!(&*crate::util::trim(t).to_ascii_lowercase(), "" | "text/css")) {
            return None;
        }
        let (text, media) = (doc.text_content(n), e.attr("media").map(str::to_string));
        let sum = BuildHasherDefault::<DefaultHasher>::default().hash_one((&text, &media));
        Some((text, media, sum))
    }
    /// La hoja de un `<style>` que un script acaba de insertar o cambiar existe en el acto:
    /// el propio script puede pedir `sheet` y anadirle reglas. Las que importan otras hojas
    /// siguen el camino normal, que sabe esperarlas.
    /// Apunta que el texto de un `<style>` cambio. Leerlo en cada cambio hacia cuadratico anadir
    /// sus reglas nodo a nodo; Chrome tambien espera a que se necesite la hoja.
    pub fn style_changed(&mut self, doc: &Document, n: NodeId) {
        if self.pending_styles.last() != Some(&n) {
            self.pending_styles.push(n);
        }
        if self.pending_styles.len() > 4096 {
            self.install_pending_styles(doc);
        }
    }
    /// Las hojas de un `<style>` o `<link>` quitado dejan de valer en el acto: el mismo script que
    /// lo quita ya lee estilos sin ellas. Lo que falte por cargar se descarta al acabar la tarea.
    fn drop_removed_sheets(&mut self, doc: &Document) {
        if !std::mem::take(&mut self.sheets_to_check) {
            return;
        }
        let mut changed = false;
        for s in &mut self.slots {
            if s.owner.is_some_and(|o| !doc.is_connected(o))
                && let Some(id) = s.id.take()
            {
                // Si vuelve al documento se lee de nuevo.
                s.source = None;
                self.styles.remove_sheet(id);
                changed = true;
            }
        }
        if changed {
            self.sheets_changed();
        }
    }
    /// Lee los `<style>` pendientes, cada uno una vez.
    pub fn install_pending_styles(&mut self, doc: &Document) {
        self.drop_removed_sheets(doc);
        if self.pending_styles.is_empty() {
            return;
        }
        let mut seen = std::collections::HashSet::new();
        for n in std::mem::take(&mut self.pending_styles) {
            if seen.insert(n) && doc.get(n).is_some() {
                self.install_style(doc, n);
            }
        }
    }
    pub fn install_style(&mut self, doc: &Document, n: NodeId) {
        let Some((text, media, sum)) = Self::style_source(doc, n) else { return };
        // Lo que la CSP no deja pasar sin mas lo decide el documento, que avisa.
        if !Self::style_allowed(&self.style_csp, doc.element(n).and_then(|e| e.attr("nonce")).unwrap_or(""), &text) {
            return;
        }
        self.style_installs += 1;
        let base = self.shared.base.borrow().as_str().to_string();
        let mut sheet = rsm_css::StyleSheet::parse(&text, Self::parse_options(doc, &base));
        if !sheet.pending_imports().is_empty() || self.slots.iter().any(|s| s.owner == Some(n) && s.loading) {
            return;
        }
        if let Some(m) = &media {
            sheet.media = MediaList::parse_str(m);
        }
        // Un `<style>` de un arbol de sombra solo vale dentro de el, de lo que se ocupa
        // `sync_shadow`: aqui queda para su `sheet`, sin efecto en el documento.
        if !doc.ancestors(n).any(|a| a == doc.root()) {
            sheet.media = MediaList::parse_str("not all");
        }
        for s in self.slots.iter_mut().filter(|s| s.owner == Some(n)) {
            s.owner = None;
            if let Some(id) = s.id.take() {
                self.styles.remove_sheet(id);
            }
        }
        let id = self.styles.add_sheet(Rc::new(sheet), rsm_css::Origin::Author);
        self.styles.set_sheet_owner(id, n);
        self.slots.push(SheetSlot {
            id: Some(id),
            loading: false,
            blocking: false,
            holds_scripts: false,
            owner: Some(n),
            href: None,
            media,
            source: Some(sum),
            scoped: None,
        });
        self.sheets_changed();
    }
    /// Un `<style>` con `nonce` y `text` pasa todas las politicas (tambien las de solo aviso, que
    /// avisa el documento) sin calcular hashes. Lo que no, lo juzga el documento con hashes y
    /// avisos.
    pub(crate) fn style_allowed(csp: &[rsm_webapi::CspPolicy], nonce: &str, text: &str) -> bool {
        csp.iter().all(|p| p.allows_inline_style(false, nonce, text, &mut |_, _| None))
    }

    /// Si se aplica un `<style>` de un arbol de sombra. Lo que no se decide sin hashes ni avisos
    /// queda para el documento; mientras, se aplica si ninguna politica que bloquea lo impide sin
    /// hashes (las de solo aviso nunca bloquean).
    fn shadow_style(csp: &[rsm_webapi::CspPolicy], verdicts: &HashMap<u64, bool>, pending: &mut Vec<(u64, String, String)>, nonce: &str, text: &str) -> bool {
        use std::hash::{BuildHasher, BuildHasherDefault, DefaultHasher};
        if Self::style_allowed(csp, nonce, text) {
            return true;
        }
        let key = BuildHasherDefault::<DefaultHasher>::default().hash_one((nonce, text));
        if let Some(v) = verdicts.get(&key) {
            return *v;
        }
        if pending.len() < 256 && !pending.iter().any(|p| p.0 == key) {
            pending.push((key, nonce.to_string(), text.to_string()));
        }
        let enforcing = csp.iter().filter(|p| p.disposition() == rsm_webapi::CspDisposition::Enforce);
        enforcing.into_iter().all(|p| p.allows_inline_style(false, nonce, text, &mut |_, _| None))
    }

    /// Hay que volver a reunir las hojas de los arboles de sombra.
    pub(crate) fn shadow_changed(&mut self) {
        self.shadow.reset();
        self.dirty = true;
    }
    /// La hoja de un `<style>` ya corresponde a su contenido actual.
    pub fn style_is_current(&mut self, doc: &Document, n: NodeId) -> bool {
        self.install_pending_styles(doc);
        let Some(s) = self.slots.iter().rev().find(|s| s.owner == Some(n)) else { return false };
        s.source.is_some() && s.source == Self::style_source(doc, n).map(|x| x.2)
    }

    pub fn sheets_changed(&mut self) {
        self.dirty = true;
        self.check_fonts = true;
    }

    /// Arbol aplanado y hojas de los arboles de sombra: lo que cambio desde la ultima vez.
    fn sync_shadow(&mut self, doc: &Document) {
        if doc.has_shadow_trees() {
            let changes = doc.take_flat_changes();
            if !changes.is_empty() && self.laid_out {
                for n in changes {
                    if doc.get(n).is_some() {
                        self.styles.invalidate_subtree(n);
                        self.layout.children_changed(doc, n);
                    }
                }
                self.dirty = true;
                self.relayout = true;
                self.check_fonts = true;
            }
        }
        let base = self.shared.base.borrow().as_str().to_string();
        let (csp, verdicts, pending) = (&self.style_csp, &self.style_verdicts, &mut self.shadow_pending);
        let linked: HashMap<NodeId, Rc<StyleSheet>> = self.slots.iter().filter_map(|s| Some((s.owner?, s.scoped.clone()?))).collect();
        if let Some((roots, document)) = self.shadow.collect(doc, &base, &linked, &mut |nonce, text| Self::shadow_style(csp, verdicts, pending, nonce, text)) {
            for (root, sheets, scope_roots) in roots {
                self.styles.set_shadow_sheets(root, sheets);
                self.styles.set_shadow_implicit_roots(root, scope_roots);
            }
            self.styles.set_adopted_sheets(document);
            self.dirty = true;
            self.check_fonts = true;
        }
    }

    /// Cambio el estado de un control: sus pseudoclases pueden ser otras.
    /// Los scripts abrieron o cerraron `n` como dialogo modal o popover: `flags` son los de
    /// `:modal` y `:popover-open` que tiene ahora, y `entry` el numero de su ultima entrada:
    /// cerrado y vuelto a abrir en la misma tarea queda encima, aunque los indicadores no cambien.
    pub fn layer_changed(&mut self, doc: &Document, n: NodeId, flags: StateFlags, entry: u32) {
        let old = self.ui.layer.get(&n).copied();
        if old.map_or(flags == StateFlags::NONE, |o| o == (flags, entry)) {
            return;
        }
        if flags == StateFlags::NONE {
            self.ui.layer.remove(&n);
            if !self.ui.fullscreen.contains(&n) {
                self.ui.layer_order.remove(&n);
            }
        } else {
            self.ui.layer.insert(n, (flags, entry));
            if old.is_none_or(|o| o.1 != entry) {
                self.ui.enter_layer(n);
            }
        }
        self.styles.state_changed(doc, n, StateFlags::MODAL | StateFlags::POPOVER_OPEN);
        self.dirty = true;
        self.canvas.stale = true;
    }

    /// El elemento que ocupa la pantalla, si el documento esta a pantalla completa.
    pub fn fullscreen_element(&self) -> Option<NodeId> {
        self.ui.fullscreen.last().copied()
    }

    /// El video de la ventana flotante es ahora `target`.
    pub fn set_picture_in_picture(&mut self, doc: &Document, target: Option<NodeId>) {
        let old = std::mem::replace(&mut self.ui.pip, target);
        if old != target {
            for n in old.into_iter().chain(target) {
                if doc.get(n).is_some() {
                    self.styles.state_changed(doc, n, StateFlags::PICTURE_IN_PICTURE);
                }
            }
            self.dirty = true;
            self.canvas.stale = true;
        }
    }

    /// Los elementos a pantalla completa pasan a ser `stack`, en orden de entrada.
    pub fn set_fullscreen(&mut self, doc: &Document, stack: &[NodeId]) {
        if self.ui.fullscreen == stack {
            return;
        }
        let old = std::mem::replace(&mut self.ui.fullscreen, stack.to_vec());
        // Uno que ya estaba y pasa arriba tambien queda encima de lo demas.
        let raised = stack.len() >= old.len() && stack.last() != old.last();
        for (i, &n) in stack.iter().enumerate() {
            if !old.contains(&n) || (raised && i + 1 == stack.len()) {
                self.ui.enter_layer(n);
            }
        }
        for &n in &old {
            if !stack.contains(&n) && !self.ui.layer.contains_key(&n) {
                self.ui.layer_order.remove(&n);
            }
        }
        for &n in old.iter().chain(stack) {
            if doc.get(n).is_some() {
                self.styles.state_changed(doc, n, StateFlags::FULLSCREEN | StateFlags::MODAL);
            }
        }
        self.dirty = true;
        self.canvas.stale = true;
    }

    /// Adopta lo que un script puso en un control. Devuelve los que cambiaron.
    pub(crate) fn mirror_control(&mut self, doc: &Document, n: NodeId, st: &rsm_webapi::ControlState) -> Vec<NodeId> {
        let changed = {
            let mut forms = self.shared.forms.borrow_mut();
            let mut changed = forms.mirror(doc, n, &st.value, st.checked, &st.selected);
            if forms.set_script_state(n, rsm_css::StateFlags(st.flags)) && !changed.contains(&n) {
                changed.push(n);
            }
            changed
        };
        for &c in &changed {
            self.control_changed(doc, c);
            self.content_resized(doc, c);
        }
        changed
    }

    /// El `<form>` y los `<fieldset>` de un control son `:invalid` segun el: se avisa de ellos.
    fn owners_changed(&mut self, doc: &Document, n: NodeId) {
        let form = rsm_editing::forms::owner(doc, n);
        let groups = doc.ancestors(n).filter(|a| doc.element(*a).is_some_and(|e| e.is_html("fieldset") || e.is_html("form")));
        for a in groups.chain(form) {
            self.styles.state_changed(doc, a, StateFlags::INVALID);
        }
    }

    /// El valor, la marca o la eleccion de un control cambiaron.
    pub fn control_changed(&mut self, doc: &Document, n: NodeId) {
        let at = self.shared.forms.borrow().get(n).filter(|c| c.kind.is_text() && c.scroll != (0.0, 0.0)).map(|c| c.scroll);
        if let Some(at) = at
            && let Some((content, st)) = controls::content_box(self, n)
            && let Some(to) = controls::field(self, doc, n, content, &st).map(|f| f.scroll)
            && to != at
        {
            if let Some(c) = self.shared.forms.borrow_mut().get_mut(n) {
                c.scroll = to;
            }
            self.box_scrolled(doc, n);
        }
        self.control_noted(doc, n);
        self.owners_changed(doc, n);
        // Con `field-sizing: content` lo que tiene es su tamano.
        if self.styles.style(n).is_some_and(|s| s.misc.field_sizing == FieldSizing::Content) {
            self.content_resized(doc, n);
        }
        // Elegir en un `<select>` cambia `:checked` en sus opciones.
        if doc.element(n).is_some_and(|e| e.is_html("select")) {
            for o in doc.descendants(n).filter(|o| doc.element(*o).is_some_and(|e| e.is_html("option"))) {
                self.styles.state_changed(doc, o, StateFlags::CHECKED);
            }
        }
    }

    /// El aviso de cada escritura de un script: solo marca el control. Lo que depende de su
    /// estado nuevo llega con [`View::mirror_control`].
    pub(crate) fn control_noted(&mut self, doc: &Document, n: NodeId) {
        // `:modal` tambien: `showModal` y `close` avisan por aqui.
        let all = StateFlags::CHECKED
            | StateFlags::INDETERMINATE
            | StateFlags::HAS_VALUE
            | StateFlags::INVALID
            | StateFlags::OUT_OF_RANGE
            | StateFlags::USER_INTERACTED
            | StateFlags::UNDEFINED
            | StateFlags::MODAL;
        self.styles.state_changed(doc, n, all);
        self.dirty = true;
        self.canvas.stale = true;
    }

    /// Estilo que pone el motor a un elemento (ver [`StyleEngine::set_extra_hint`]).
    pub(crate) fn set_extra_hint(&mut self, n: NodeId, prop: &'static str, value: String) {
        self.styles.set_extra_hint(n, prop, Some(value));
        self.dirty = true;
        self.canvas.stale = true;
    }

    // --- Calculo ---

    /// Pone al dia solo los estilos, para leer el de `node` (`getComputedStyle`) sin esperar al
    /// layout; si depende de un contenedor de consultas, lo pone todo al dia.
    pub fn flush_style(&mut self, doc: &Document, now: Instant, node: NodeId) {
        if !self.laid_out {
            return self.flush(doc, now);
        }
        // Un `<style>` recien puesto o cambiado cuenta ya para `getComputedStyle`.
        self.install_pending_styles(doc);
        self.root = doc.document_element();
        self.sync_shadow(doc);
        if self.restyle_step(doc, now) != StyleChange::None {
            self.style_pending = true;
        }
        // Se mira despues de recalcular: la primera regla `@container` se conoce entonces.
        if self.styles.depends_on_layout(doc, node) {
            self.flush(doc, now);
        }
    }

    /// El estilo de un elemento sin caja (dentro de `display: none`, en `<head>`...): se calcula
    /// al pedirlo, con el de los antepasados que tampoco lo tengan, y se guarda hasta el
    /// siguiente cambio. `None` fuera del arbol que se pinta (suelto o sin ranura), como en
    /// Chrome. Con los estilos ya al dia (ver [`View::flush_style`]).
    pub(crate) fn unrendered_style(&mut self, doc: &Document, node: NodeId) -> Option<Rc<ComputedStyle>> {
        let key = (self.styles.restyle_generation(), doc.version());
        if (self.unrendered.0, self.unrendered.1) != key {
            self.unrendered = (key.0, key.1, HashMap::new());
        }
        if let Some(s) = self.unrendered.2.get(&node) {
            return Some(s.clone());
        }
        let mut top = node;
        while let Some(p) = doc.flat_parent(top) {
            // La sombra interna de `<audio>` y `<video>` no tiene ranuras: sus hijos quedan fuera.
            if doc.element(p).is_some_and(|e| e.is_html("audio") || e.is_html("video")) {
                return None;
            }
            top = p;
        }
        if top != doc.root() {
            return None;
        }
        let st = state(&self.ui, &self.shared, doc);
        let mut style = self.styles.computed_style(doc, &st, node, None)?;
        // Sin caja no hay matriz, y el minimo automatico vale 0 (Chrome).
        let zero = || Size::Length(LengthPercentage::Px(0.0));
        let s = Rc::make_mut(&mut style);
        s.set(PropertyValue::transform(Transform::none()));
        if s.layout.min_width == Size::Auto {
            s.set(PropertyValue::min_width(zero()));
        }
        if s.layout.min_height == Size::Auto {
            s.set(PropertyValue::min_height(zero()));
        }
        if self.unrendered.2.len() >= MAX_UNRENDERED {
            self.unrendered.2 = HashMap::new();
        }
        self.unrendered.2.insert(node, style.clone());
        Some(style)
    }

    /// El de un pseudoelemento de lo que no tiene caja, si alguna regla lo selecciona.
    pub(crate) fn unrendered_pseudo_style(&mut self, doc: &Document, node: NodeId, pseudo: PseudoElement) -> Option<Rc<ComputedStyle>> {
        let st = state(&self.ui, &self.shared, doc);
        let nothing = Rc::new(DeclarationBlock::parse("", &ParseOptions::default()));
        let mut style = self.styles.computed_pseudo_style(doc, &st, node, pseudo, &nothing)?;
        if matches!(pseudo, PseudoElement::Before | PseudoElement::After) && style.misc.content == Content::Normal {
            Rc::make_mut(&mut style).set(PropertyValue::content(Content::None));
        }
        Some(style)
    }

    /// Recalcula estilos y animaciones pendientes. Devuelve si cambio algo.
    fn restyle_step(&mut self, doc: &Document, now: Instant) -> StyleChange {
        let mut change = StyleChange::None;
        if self.dirty {
            self.dirty = false;
            self.animate = false;
            // Como en Blink, los valores animados de este instante entran en la misma pasada que
            // los cambios del DOM; el motor de estilos guarda aparte el estilo sin ellos para las
            // animaciones. Antes se retiraban, se recalculaba y se volvian a poner: dos pasadas
            // por cada elemento animado tras cada cambio (AliExpress, en cada consulta de layout).
            self.anims.apply(&mut self.styles, now);
            let st = state(&self.ui, &self.shared, doc);
            let before = self.styles.restyle_generation();
            let s = self.styles.restyle(doc, &st);
            self.restyled_elements += s.elements as u64;
            note_restyled(&self.styles, before, &mut self.images_due);
            let passed = self.styles.restyle_generation() != before;
            if passed {
                // Los estilos sueltos ya no valen: fuera, sin esperar a que se pidan otra vez.
                self.unrendered.2 = HashMap::new();
            }
            if s.elements > 0 {
                change = StyleChange::Unknown;
            }
            let gone = if std::mem::take(&mut self.nodes_removed) { self.anims.disconnected(doc, &self.styles) } else { Vec::new() };
            if passed || !gone.is_empty() {
                let changed = match passed {
                    true => self.styles.restyled_since(before).map(|c| c.iter().copied().chain(gone).collect()),
                    false => Some(gone),
                };
                self.anims.detect_in(doc, &mut self.styles, &st, now, changed);
            }
            drop(st);
            self.install_scripted(doc);
            let st = state(&self.ui, &self.shared, doc);
            // Solo las que empiezan, cambian o acaban con esta pasada.
            if self.anims.apply(&mut self.styles, now) {
                let before = self.styles.restyle_generation();
                self.restyled_elements += self.styles.restyle(doc, &st).elements as u64;
                note_restyled(&self.styles, before, &mut self.images_due);
                change = StyleChange::Unknown;
            }
        } else if self.animate {
            self.animate = false;
            self.install_scripted(doc);
            if self.anims.apply(&mut self.styles, now) {
                let st = state(&self.ui, &self.shared, doc);
                let before = self.styles.restyle_generation();
                self.restyled_elements += self.styles.restyle(doc, &st).elements as u64;
                note_restyled(&self.styles, before, &mut self.images_due);
                change = StyleChange::Unknown;
            }
        }
        let key = (self.styles.restyle_generation(), doc.version());
        if key != self.svg_hidden.0 {
            self.svg_hidden.0 = key;
            let st = state(&self.ui, &self.shared, doc);
            crate::svg::page_hidden_styles(doc, &mut self.styles, &st, &mut self.svg_uses, &mut self.svg_hidden.1);
        }
        change
    }

    /// Pone al dia estilos y layout. Es barato si no hay nada pendiente.
    pub fn flush(&mut self, doc: &Document, now: Instant) {
        self.install_pending_styles(doc);
        self.root = doc.document_element();
        self.sync_shadow(doc);
        let mut change = self.restyle_step(doc, now);
        // Estilos recalculados antes solo para leerlos: el layout aun no los ha visto.
        if std::mem::take(&mut self.style_pending) {
            change = StyleChange::Unknown;
        }
        if change == StyleChange::None && !self.relayout && self.laid_out {
            self.scan_fonts(doc, now);
            return;
        }
        if change != StyleChange::None {
            self.style_gen += 1;
            self.canvas.stale = true;
            self.check_fonts |= self.fonts.take_stale();
        }
        let first = !self.laid_out;
        self.layout_passes += 1;
        self.relayout = false;
        self.laid_out = true;
        let was = self.root_scroll(doc);
        let stats = self.layout.update(doc, &self.styles, if first { StyleChange::Unknown } else { change });
        self.boxes_laid_out += stats.laid_out as u64;
        // `scroll-snap` pudo mover el documento: el compositor tiene que seguirlo.
        let at = self.root_scroll(doc);
        if at != was
            && self.layout.root_snaps()
            && let Some(root) = doc.document_element()
        {
            self.scroll_to(doc, root, at.0, at.1);
        }
        self.containers(doc);
        self.canvas.stale = true;
        if !self.scrolled.is_empty() && first {
            for (n, (x, y)) in std::mem::take(&mut self.scrolled) {
                self.scroll_to(doc, n, x, y);
            }
        }
        self.scan_fonts(doc, now);
    }

    /// Como [`View::flush`], para una consulta de un script (`offsetWidth`, `getComputedStyle`...).
    /// No busca que fuentes web hacen falta: recorrer el documento tras cada cambio del DOM
    /// costaba mas que el resto de la consulta, y sus descargas no empiezan hasta la siguiente
    /// vuelta de la pagina, que si las busca. Con caras locales si, porque estan al momento.
    pub fn flush_for_script(&mut self, doc: &Document, now: Instant) {
        self.script_flush = !self.fonts.has_local();
        self.flush(doc, now);
        self.script_flush = false;
    }

    /// Busca las fuentes web que hacen falta si algo pudo cambiarlas.
    fn scan_fonts(&mut self, doc: &Document, now: Instant) {
        if self.script_flush || !std::mem::take(&mut self.check_fonts) {
            return;
        }
        if self.sync_font_rules() {
            // Se retiro una fuente en uso.
            self.rebuild_fonts(doc);
            return self.flush(doc, now);
        }
        let (req, ready) = self.fonts.needed(doc, &self.styles, now);
        self.want_fonts.extend(req);
        if ready {
            // Fuentes locales: ya estan disponibles.
            self.rebuild_fonts(doc);
            self.check_fonts = false;
            self.flush(doc, now);
        }
    }

    /// Las consultas de contenedor dependen del layout, y el layout de ellas.
    fn containers(&mut self, doc: &Document) {
        for _ in 0..4 {
            let sizes = self.layout.take_container_changes();
            if sizes.is_empty() {
                return;
            }
            for (n, s) in sizes {
                self.styles.set_container_size(n, Some(s));
            }
            let st = state(&self.ui, &self.shared, doc);
            let before = self.styles.restyle_generation();
            let s = self.styles.restyle(doc, &st);
            self.restyled_elements += s.elements as u64;
            note_restyled(&self.styles, before, &mut self.images_due);
            if s.elements == 0 {
                return;
            }
            self.style_gen += 1;
            self.boxes_laid_out += self.layout.update(doc, &self.styles, StyleChange::Unknown).laid_out as u64;
        }
    }

    /// Queda por recalcular algo que puede cambiar la geometria.
    pub fn geometry_pending(&self) -> bool {
        self.dirty || self.relayout || self.style_pending
    }

    /// Lo que cambia con la geometria que ven los observadores de tamano e interseccion.
    pub fn geometry_key(&self, doc: &Document) -> (u64, (f32, f32)) {
        (self.layout_passes + self.scroll_gen, self.root_scroll(doc))
    }

    /// Queda algo por recalcular.
    pub fn pending(&self) -> bool {
        self.dirty || self.relayout || self.style_pending || self.animate || self.canvas.stale || self.canvas.order.is_some() || self.blank.dirty
    }

    // --- Recursos ---

    /// Pide la imagen de una URL si aun no se conoce.
    pub fn request_image(&mut self, key: &Rc<str>) {
        let mut images = self.shared.images.borrow_mut();
        if images.add(key, false) {
            self.want_images.push((key.clone(), None, None, Priority::Auto));
        }
        images.hold(key);
    }

    /// Imagenes de los estilos de los elementos que generan caja. Solo se miran los restilados
    /// desde la ultima vez, si se sabe cuales: en YouTube el estilo cambia en casi cada vuelta y
    /// recorrer el documento entero cada vez se notaba.
    pub fn request_style_images(&mut self, doc: &Document) {
        use rsm_css::PseudoElement as P;
        let mut seen: HashSet<*const ComputedStyle> = HashSet::new();
        let mut urls: Vec<UrlRef> = Vec::new();
        let nodes: Box<dyn Iterator<Item = NodeId>> = match self.images_due.replace(Vec::new()) {
            Some(mut v) => {
                v.sort_unstable();
                v.dedup();
                Box::new(v.into_iter())
            }
            None => Box::new(doc.descendants(doc.root())),
        };
        self.images_checked = 0;
        for n in nodes {
            self.images_checked += 1;
            let Some(st) = self.styles.style(n) else { continue };
            if st.layout.display == rsm_css::values::Display::None {
                continue;
            }
            let pseudos = [P::Before, P::After, P::Marker].into_iter().filter_map(|p| self.styles.pseudo_style(n, p));
            for s in std::iter::once(st).chain(pseudos) {
                if seen.insert(Rc::as_ptr(&s)) {
                    s.image_urls(&mut |u| urls.push(u.clone()));
                }
            }
        }
        for u in urls {
            if let Some(k) = self.shared.resolve(&u) {
                self.request_image(&k);
            }
        }
    }
}

/// Anota en `due` los elementos que restilo la ultima pasada (desde `before`), o lo deja en
/// `None` si no se sabe cuales o son demasiados.
fn note_restyled(styles: &StyleEngine, before: u64, due: &mut Option<Vec<NodeId>>) {
    if styles.restyle_generation() == before {
        return;
    }
    match (due.as_mut(), styles.restyled_since(before)) {
        (Some(v), Some(list)) if v.len() + list.len() <= MAX_IMAGE_SCAN => v.extend_from_slice(list),
        _ => *due = None,
    }
}

impl View {
    /// El elemento esta cerca de lo visible.
    pub fn near_viewport(&self, n: NodeId) -> bool {
        let (w, h) = self.env.css_size();
        // Sin caja (por ejemplo, oculto) no se acerca nunca.
        self.layout
            .bounding_client_rect(n)
            .is_some_and(|r| r.x < w + LAZY_MARGIN && r.right() > -LAZY_MARGIN && r.y < h + LAZY_MARGIN && r.bottom() > -LAZY_MARGIN)
    }

    // --- Interaccion ---

    fn restate(&mut self, doc: &Document, old: &[NodeId], new: &[NodeId], flag: StateFlags) {
        let diff: Vec<NodeId> = old.iter().filter(|n| !new.contains(n)).chain(new.iter().filter(|n| !old.contains(n))).copied().collect();
        for n in diff {
            self.styles.state_changed(doc, n, flag);
            self.dirty = true;
        }
    }

    fn chain(doc: &Document, n: Option<NodeId>) -> Vec<NodeId> {
        n.into_iter().flat_map(|n| std::iter::once(n).chain(doc.ancestors(n))).filter(|n| doc.element(*n).is_some()).collect()
    }

    /// Lo que hay bajo un punto del viewport, entrando en los `<svg>` en linea hasta sus formas.
    pub(crate) fn hit_test(&self, doc: &Document, x: f32, y: f32) -> Option<rsm_layout::Hit> {
        self.layout.hit_test(x, y).map(|h| svg::hit::refine(self, doc, h))
    }

    /// Los elementos bajo un punto, el de encima primero; en un `<svg>` en linea, delante la
    /// forma que hay encima.
    pub(crate) fn elements_at(&self, doc: &Document, x: f32, y: f32) -> Vec<NodeId> {
        let mut all = self.layout.elements_at(x, y);
        if let Some(h) = self.hit_test(doc, x, y)
            && !all.contains(&h.element)
        {
            all.insert(0, h.element);
        }
        all
    }

    /// El punto del texto bajo una posicion del viewport (`caretPositionFromPoint`) y la caja del
    /// cursor en el. En un campo de texto, el campo y la posicion en su valor.
    pub(crate) fn caret_from_point(&self, doc: &Document, x: f32, y: f32) -> Option<(NodeId, u32, Option<rsm_layout::Rect>)> {
        let (width, height) = self.env.css_size();
        if x < 0.0 || y < 0.0 || x >= width || y >= height {
            return None;
        }
        let element = self.hit_test(doc, x, y)?.element;
        let e = doc.element(element)?;
        let utf16 = |s: &str| s.encode_utf16().count() as u32;
        if self.shared.forms.borrow().get(element).is_some_and(|c| c.kind.is_text()) {
            let (content, st) = crate::controls::content_box(self, element)?;
            let field = crate::controls::field(self, doc, element, content, &st)?;
            let at = field.hit(x, y);
            let value = self.shared.forms.borrow().get(element).map(|c| c.edit.text().get(..at).map_or(0, utf16))?;
            return Some((element, value, Some(field.caret(at))));
        }
        // Delante o detras de lo que no tiene texto dentro, segun la mitad pulsada.
        if ["img", "video", "audio", "canvas", "iframe", "object", "embed", "input", "select", "br", "hr", "svg"].iter().any(|n| e.name == **n) {
            let parent = doc.get(element).and_then(|n| n.parent())?;
            let index = doc.children(parent).position(|c| c == element)? as u32;
            let after = self.layout.bounding_client_rect(element).is_some_and(|r| x > r.x + r.w / 2.0);
            return Some(self.caret_point(doc, parent, index + u32::from(after)));
        }
        // La posicion de texto mas cercana, si es de dentro de lo pulsado.
        let position =
            self.layout.position_at(doc, x, y).filter(|p| std::iter::successors(Some(p.node), |&n| doc.shadow_including_parent(n)).any(|n| n == element));
        let (node, offset) = match position {
            Some(p) => (p.node, doc.get(p.node).and_then(|n| n.as_text()).and_then(|t| t.get(..p.offset)).map_or(0, utf16)),
            None => (element, 0),
        };
        Some(self.caret_point(doc, node, offset))
    }

    fn caret_point(&self, doc: &Document, node: NodeId, offset: u32) -> (NodeId, u32, Option<rsm_layout::Rect>) {
        let rect = rsm_editing::caret::caret_rect(doc, &self.layout, rsm_editing::point::Point::new(node, offset));
        (node, offset, rect)
    }

    pub fn set_hover(&mut self, doc: &Document, n: Option<NodeId>) {
        let mut new = Self::chain(doc, n);
        // Una etiqueta transmite el estado a su control.
        if let Some(c) = new.iter().find_map(|l| crate::input::labeled(doc, *l)).filter(|c| !new.contains(c)) {
            new.push(c);
        }
        if new != self.ui.hover {
            let old = std::mem::replace(&mut self.ui.hover, new.clone());
            self.restate(doc, &old, &new, StateFlags::HOVER);
        }
    }

    pub fn set_active(&mut self, doc: &Document, n: Option<NodeId>) {
        let new = Self::chain(doc, n);
        if new != self.ui.active {
            let old = std::mem::replace(&mut self.ui.active, new.clone());
            self.restate(doc, &old, &new, StateFlags::ACTIVE);
        }
    }

    pub fn set_focus(&mut self, doc: &Document, n: Option<NodeId>, visible: bool) {
        if n == self.ui.focus && visible == self.ui.focus_visible {
            return;
        }
        let old = Self::chain(doc, self.ui.focus);
        let new = Self::chain(doc, n);
        let same = self.ui.focus == n;
        if !same
            && let Some(old) = self.ui.focus
            && self
                .shared
                .forms
                .borrow_mut()
                .get_mut(old)
                .is_some_and(|c| matches!(c.kind, Kind::Text | Kind::Password) && std::mem::replace(&mut c.scroll, (0.0, 0.0)) != (0.0, 0.0))
        {
            self.canvas.stale = true;
        }
        (self.ui.focus, self.ui.focus_visible) = (n, visible);
        self.restate(doc, &old, &new, StateFlags::FOCUS_WITHIN);
        for n in old.first().into_iter().chain(new.first()) {
            let f = if same { StateFlags::FOCUS_VISIBLE } else { StateFlags::FOCUS | StateFlags::FOCUS_VISIBLE | StateFlags::FOCUS_WITHIN };
            self.styles.state_changed(doc, *n, f);
        }
        self.dirty = true;
        self.canvas.stale = true;
    }

    pub fn set_target(&mut self, doc: &Document, n: Option<NodeId>) {
        let old = std::mem::replace(&mut self.ui.target, n);
        let (a, b) = (old.as_slice(), n.as_slice());
        self.restate(doc, a, b, StateFlags::TARGET);
    }

    pub fn set_visited(&mut self, doc: &Document, n: NodeId) {
        if self.ui.visited.insert(n) && self.laid_out {
            self.styles.state_changed(doc, n, StateFlags::VISITED);
            self.dirty = true;
        }
    }

    // --- Desplazamiento ---

    pub fn root_scroll(&self, doc: &Document) -> (f32, f32) {
        let m = doc.document_element().map(|r| self.layout.scroll_metrics(r)).unwrap_or_default();
        (m.left, m.top)
    }

    /// Desplaza en el acto, ajustado a pixeles fisicos para poder reutilizar lo pintado.
    pub fn scroll_to(&mut self, doc: &Document, n: NodeId, x: f32, y: f32) -> bool {
        let m = self.layout.scroll_metrics(n);
        let s = self.env.px();
        let snap = |v: f32, max: f32| if v >= max { max } else { (v * s).round() / s };
        let root = doc.document_element() == Some(n);
        let (mut x, mut y) = (snap(x, m.max_left), snap(y, m.max_top));
        if root {
            // Siempre en pixeles enteros, tambien al final: asi se aprovecha lo pintado.
            (x, y) = (x.min((m.max_left * s).floor() / s), y.min((m.max_top * s).floor() / s));
        }
        let at = self.layout.set_scroll(n, x, y);
        self.scrolls += 1;
        let moved = at != (m.left, m.top);
        if root && self.env.composited {
            self.canvas.order((at.0 * s, at.1 * s), None);
            self.canvas.stale |= self.canvas.frame.as_ref().is_none_or(|f| f.rigid || !f.covers((at.0 * s, at.1 * s), 0.0));
        } else if moved {
            self.canvas.stale = true;
        }
        self.root_moved |= moved && root;
        if moved && !root {
            self.box_scrolled(doc, n);
            self.scroll_gen += 1;
            if at == (0.0, 0.0) {
                self.scrolled.remove(&n);
            } else {
                self.scrolled.insert(n, at);
            }
        }
        moved
    }

    /// Lo que hay dentro de `n` (no el documento) se ha desplazado.
    pub(crate) fn box_scrolled(&mut self, doc: &Document, n: NodeId) {
        self.moved_boxes.push(doc, n);
        self.canvas.stale = true;
    }

    /// `n` (el documento, si es la raiz) aun va de camino.
    pub(crate) fn gliding_box(&self, doc: &Document, n: NodeId, now: Instant) -> bool {
        let root = doc.document_element();
        let n = if n == doc.root() { root } else { Some(n) };
        self.glides.iter().any(|g| Some(g.node) == n) || (n == root && self.goal.is_some_and(|g| g.1 > now))
    }

    /// Zonas donde la rueda no desplaza sin mas el documento: cajas con barra propia, controles
    /// que desplazan su contenido y elementos con oyentes que pueden cancelarla.
    pub fn own_wheel(&self) -> Vec<OwnWheel> {
        let s = self.env.px();
        let f = |v: f32| (v * s).clamp(-1e9, 1e9);
        let mut out = Vec::new();
        let mut add = |n: NodeId, axes: (bool, bool), listener: bool| {
            let Some(r) = self.layout.bounding_client_rect(n).filter(|r| r.w > 0.0 && r.h > 0.0) else { return };
            let rect = rsm_gfx::Rect::from_ltrb(f(r.x), f(r.y), f(r.right()), f(r.bottom())).round_out();
            let (space, axes) = match self.layout.anchor_of(n) {
                None => (Space::Document, axes),
                Some(Anchor::Sticky(r)) => (Space::Sticky(r, s), axes),
                Some(_) => (Space::Fixed, axes),
            };
            out.push(OwnWheel { rect, space, axes, listener });
        };
        for n in self.layout.scroll_boxes() {
            let m = self.layout.scroll_metrics(n);
            add(n, (m.max_left - m.min_left > 0.5, m.max_top > 0.5), false);
        }
        for n in self.wheel_blockers.iter().flatten() {
            add(*n, (true, true), true);
        }
        for n in self.shared.forms.borrow().scrollable() {
            add(n, (false, true), false);
        }
        for (n, (_, view)) in &self.frames {
            if view.takes_wheel() {
                add(*n, (true, true), false);
            }
        }
        let viewport = rsm_gfx::IRect::new(0, 0, self.env.width as i32, self.env.height as i32);
        // Un oyente de ventana, documento o `<body>` manda en todo el viewport.
        if self.wheel_blockers.contains(&None) {
            out.push(OwnWheel { rect: viewport, space: Space::Fixed, axes: (true, true), listener: true });
        }
        // El documento con `scroll-snap` lo desplaza la pagina, que sabe a donde ajustarlo.
        let root_snaps = self.layout.root_snaps();
        // El documento con `overflow: hidden` no lo desplaza la rueda: decide la pagina.
        let (ox, oy) = self.layout.viewport_overflow();
        let fixed = |o: rsm_css::values::Overflow| matches!(o, rsm_css::values::Overflow::Hidden | rsm_css::values::Overflow::Clip);
        if fixed(ox) || fixed(oy) || root_snaps {
            out.push(OwnWheel { rect: viewport, space: Space::Fixed, axes: (fixed(ox) || root_snaps, fixed(oy) || root_snaps), listener: false });
        }
        if self.popup.is_some() {
            out.push(OwnWheel { rect: viewport, space: Space::Fixed, axes: (true, true), listener: false });
        }
        out
    }

    /// A donde va el desplazamiento de `n`: el destino de su animacion o donde esta.
    fn scroll_goal(&self, doc: &Document, n: NodeId, now: Instant) -> (f32, f32) {
        let m = self.layout.scroll_metrics(n);
        let goal = self.goal.filter(|g| g.1 > now && doc.document_element() == Some(n)).map(|g| g.0);
        self.glides.iter().find(|g| g.node == n).map(|g| g.to).or(goal).unwrap_or((m.left, m.top))
    }

    /// Desplaza un contenedor con `scroll-snap` a la siguiente posicion de ajuste en el sentido
    /// pedido. `false` (sin hacer nada) si `n` no ajusta.
    pub fn glide_snapped(&mut self, doc: &Document, n: NodeId, dx: f32, dy: f32, now: Instant) -> bool {
        if !self.layout.snaps(n) {
            return false;
        }
        let base = self.scroll_goal(doc, n, now);
        let to = self.layout.snap_scroll(n, Some(base), (base.0 + dx, base.1 + dy));
        self.glide_to(doc, n, to.0, to.1, now, SNAP_GLIDE);
        true
    }

    /// Al acabar un arrastre o un gesto que empezo en `from`, lleva `n` a su posicion de ajuste.
    pub fn settle_snap(&mut self, doc: &Document, n: NodeId, from: Option<(f32, f32)>, now: Instant) {
        if self.layout.snaps(n) {
            let m = self.layout.scroll_metrics(n);
            let to = self.layout.snap_scroll(n, from, (m.left, m.top));
            self.glide_to(doc, n, to.0, to.1, now, SNAP_GLIDE);
        }
    }

    /// Desplaza con una animacion corta, sumandose a la que hubiera.
    pub fn glide_by(&mut self, doc: &Document, n: NodeId, dx: f32, dy: f32, now: Instant) -> bool {
        let base = self.scroll_goal(doc, n, now);
        let before = self.canvas.order.take();
        let moved = self.glide_to(doc, n, base.0 + dx, base.1 + dy, now, Duration::from_millis(150));
        let mine = self.canvas.order.take();
        self.canvas.order = before;
        let Some(o) = mine else { return moved };
        match o.glide {
            Some(time) => {
                let s = self.env.px();
                self.canvas.order_by(o.to, (dx * s, dy * s), time);
            }
            None => self.canvas.order = Some(o),
        }
        moved
    }

    pub fn glide_to(&mut self, doc: &Document, n: NodeId, x: f32, y: f32, now: Instant, time: Duration) -> bool {
        let m = self.layout.scroll_metrics(n);
        let to = (x.clamp(m.min_left, m.max_left), y.clamp(0.0, m.max_top));
        let had = self.glides.iter().any(|g| g.node == n);
        self.glides.retain(|g| g.node != n);
        if to == (m.left, m.top) {
            return had;
        }
        if self.env.reduced_motion || !self.env.visible {
            return self.scroll_to(doc, n, to.0, to.1);
        }
        if self.env.composited && doc.document_element() == Some(n) && self.canvas.frame.as_ref().is_some_and(|f| !f.rigid) {
            let s = self.env.px();
            self.canvas.order((to.0 * s, to.1 * s), Some(time));
            self.goal = Some((to, now + time));
            return true;
        }
        self.glides.push(Glide { node: n, from: (m.left, m.top), to, start: now, time });
        true
    }

    pub fn stop_glide(&mut self, n: NodeId) {
        self.goal = None;
        self.glides.retain(|g| g.node != n);
    }

    /// Avanza los desplazamientos suaves. Devuelve los elementos que se movieron.
    pub fn advance_glides(&mut self, doc: &Document, now: Instant) -> Vec<NodeId> {
        let mut moved = Vec::new();
        for g in std::mem::take(&mut self.glides) {
            let t = (now.saturating_duration_since(g.start).as_secs_f32() / g.time.as_secs_f32()).min(1.0);
            let k = 1.0 - (1.0 - t).powi(3);
            let (x, y) = (g.from.0 + (g.to.0 - g.from.0) * k, g.from.1 + (g.to.1 - g.from.1) * k);
            if self.scroll_to(doc, g.node, x, y) {
                moved.push(g.node);
            }
            if t < 1.0 {
                self.glides.push(g);
            }
        }
        moved
    }

    /// Animacion de `Element.animate()`: se muestrea desde el siguiente fotograma.
    pub fn script_animation(&mut self, doc: &Document, n: NodeId, id: u64, spec: Option<&rsm_webapi::ScriptAnimation>, now: Instant) {
        self.pending_anims.retain(|p| (p.0, p.1) != (n, id));
        match spec {
            Some(s) => {
                // Sin pasadas (pagina oculta) la cola no crece sin limite.
                if self.pending_anims.len() >= MAX_PENDING_ANIMATIONS {
                    self.flush(doc, now);
                }
                self.pending_anims.push((n, id, s.clone(), now));
            }
            None => {
                let st = state(&self.ui, &self.shared, doc);
                self.anims.set_scripted(doc, &mut self.styles, &st, (n, id), None, now);
            }
        }
        self.animate = true;
    }

    /// Las transiciones y animaciones de CSS de `target` (con `subtree`, tambien las de sus
    /// pseudoelementos y descendientes), o de todo el documento, en orden de composicion:
    /// primero las transiciones, por el cambio de estilo que las creo, el elemento y la
    /// propiedad; despues las animaciones, por el elemento y su sitio en `animation-name`.
    pub fn css_animations(&mut self, doc: &Document, target: Option<NodeId>, subtree: bool, now: Instant) -> Vec<CssAnimation> {
        self.flush_style(doc, now, target.unwrap_or_else(|| doc.root()));
        self.install_scripted(doc);
        let inside = |mut n: NodeId, t: NodeId| loop {
            if n == t {
                return true;
            }
            let Some(p) = doc.get(n).and_then(|x| x.parent()) else { return false };
            n = p;
        };
        let want = |n: NodeId, pseudo: Option<PseudoElement>| match target {
            None => true,
            Some(t) if subtree => inside(n, t),
            Some(t) => n == t && pseudo.is_none(),
        };
        let mut list = self.anims.css_list(want, now);
        // El orden del arbol solo hay que buscarlo si hay mas de un elemento.
        let mut order: HashMap<NodeId, usize> = list.iter().map(|a| (a.node, usize::MAX)).collect();
        if order.len() > 1 {
            for (i, n) in doc.descendants(target.unwrap_or_else(|| doc.root())).enumerate() {
                if let Some(at) = order.get_mut(&n) {
                    *at = i + 1;
                }
            }
            // El propio elemento va delante de sus descendientes.
            if let Some(at) = target.and_then(|t| order.get_mut(&t)) {
                *at = 0;
            }
        }
        let pseudo_rank = |p: Option<PseudoElement>| match p {
            None => 0,
            Some(PseudoElement::Marker) => 1,
            Some(PseudoElement::Before) => 2,
            Some(PseudoElement::After) => 3,
            Some(_) => 4,
        };
        list.sort_by_cached_key(|a| {
            let (generation, index) = if a.transition { (a.order, 0) } else { (0, a.order) };
            (!a.transition, generation, order.get(&a.node).copied(), pseudo_rank(a.pseudo), index, a.name.clone())
        });
        list
    }

    /// Como esta ahora la transicion o animacion `id`; ver `Animations::css_info`.
    pub fn css_animation(&mut self, doc: &Document, id: u64, now: Instant) -> Option<CssAnimation> {
        self.flush_style(doc, now, doc.root());
        self.anims.css_info(id, now)
    }

    /// Los fotogramas clave de `id`, con sus valores como los daria `getComputedStyle`.
    pub fn css_keyframes(&mut self, doc: &Document, id: u64, now: Instant) -> Vec<CssKeyframe> {
        self.flush_style(doc, now, doc.root());
        let Some(((node, pseudo), frames)) = self.anims.css_frames(id) else { return Vec::new() };
        let style = match pseudo {
            None => self.styles.base_style(node),
            Some(p) => self.styles.base_pseudo_style(node, p),
        };
        let Some(style) = style else { return Vec::new() };
        let mut style = (*style).clone();
        frames
            .into_iter()
            .map(|f| {
                let mut values: Vec<(String, String)> = f
                    .values
                    .into_iter()
                    .map(|v| {
                        let name = v.id().name();
                        style.set(v);
                        (name.to_string(), style.resolved_value(name))
                    })
                    .collect();
                values.extend(f.custom.into_iter().map(|(name, v)| (name.to_string(), v.map_or_else(String::new, |v| v.to_string()))));
                values.sort();
                CssKeyframe { offset: f.offset, easing: f.easing, composite: f.composite, values }
            })
            .collect()
    }

    /// Lo que un script le pide a una transicion o animacion de CSS.
    pub fn css_control(&mut self, doc: &Document, id: u64, control: CssControl, now: Instant) -> Option<u32> {
        self.flush_style(doc, now, doc.root());
        let rev = self.anims.css_control(id, control, now)?;
        self.animate = true;
        Some(rev)
    }

    /// Crea o cambia las animaciones pedidas por scripts, con los estilos ya al dia.
    fn install_scripted(&mut self, doc: &Document) {
        if self.pending_anims.is_empty() {
            return;
        }
        let st = state(&self.ui, &self.shared, doc);
        for (n, id, spec, at) in self.pending_anims.drain(..) {
            self.anims.set_scripted(doc, &mut self.styles, &st, (n, id), Some(&spec), at);
        }
    }

    /// Hay que seguir pidiendo fotogramas.
    pub fn animating(&mut self) -> bool {
        self.animate |= self.anims.running();
        self.animate || self.gliding() || self.blank.animating
    }

    /// Algo se esta desplazando con suavidad aqui o en un documento de dentro.
    pub(crate) fn gliding(&self) -> bool {
        !self.glides.is_empty() || self.frames.values().any(|f| f.1.gliding())
    }

    /// El viewport de este documento de dentro, o de uno suyo, se movio sin dar su aviso.
    pub(crate) fn frames_moved(&self) -> bool {
        self.root_moved || !self.moved_boxes.is_empty() || !self.scroll_ends.is_empty() || self.frames.values().any(|f| f.1.frames_moved())
    }

    /// La rueda sobre este documento de dentro puede no ser de quien lo contiene: algo suyo, o de
    /// uno de mas dentro, se desplaza.
    fn takes_wheel(&self) -> bool {
        let moves = |n| {
            let m = self.layout.scroll_metrics(n);
            m.max_left - m.min_left > 0.5 || m.max_top > 0.5
        };
        (!self.env.no_scrollbars && self.root.is_some_and(moves))
            || self.layout.scroll_boxes().into_iter().any(moves)
            || self.shared.forms.borrow().scrollable().into_iter().next().is_some()
            || self.frames.values().any(|f| f.1.takes_wheel())
    }

    /// Vistas de documentos en blanco que cuelgan de esta, a cualquier profundidad.
    pub fn frame_views(&self) -> usize {
        self.frames.values().map(|f| 1 + f.1.frame_views()).sum()
    }

    pub fn memory(&self) -> usize {
        let m = self.layout.memory_usage();
        m.box_bytes
            + m.fragment_bytes
            + self.styles.memory_usage().1
            + self.shared.images.borrow().memory()
            + self.shared.forms.borrow().memory()
            + self.fonts.memory()
            + self.shared.shaper().cache_bytes()
            + self.frames.values().map(|f| f.1.memory()).sum::<usize>()
            + self.canvas.memory()
    }
}

/// Atributos que nada del layout lee del documento: solo cuentan a traves del estilo.
fn style_only_attribute(name: &str) -> bool {
    matches!(name, "class" | "style" | "id" | "title" | "role" | "tabindex") || name.starts_with("data-") || name.starts_with("aria-")
}

// --- `srcset`, `sizes` y `<picture>` ---

/// Elige la imagen de un `<img>`: (URL sin resolver, densidad).
pub(crate) fn pick_source(doc: &Document, n: NodeId, styles: &mut StyleEngine) -> Option<(String, f32)> {
    let e = doc.element(n)?;
    if let Some(parent) = doc.get(n)?.parent().filter(|p| doc.element(*p).is_some_and(|p| p.is_html("picture"))) {
        for s in doc.children(parent).take_while(|c| *c != n) {
            let Some(src) = doc.element(s).filter(|x| x.is_html("source")) else { continue };
            let Some(set) = src.attr("srcset") else { continue };
            if rsm_css::source_admitted(src, styles.device())
                && let Some(p) = pick_candidate(set, src.attr("sizes"), n, doc, styles)
            {
                return Some(p);
            }
        }
    }
    if let Some(p) = e.attr("srcset").and_then(|s| pick_candidate(s, e.attr("sizes"), n, doc, styles)) {
        return Some(p);
    }
    e.attr("src").map(|s| (s.to_string(), 1.0))
}

enum Descriptor {
    Density(f32),
    Width(f32),
}

fn candidates(set: &str) -> Vec<(&str, Descriptor)> {
    let mut out = Vec::new();
    let mut rest = set;
    while out.len() < 256 {
        rest = rest.trim_start_matches(|c: char| c.is_ascii_whitespace() || c == ',');
        if rest.is_empty() {
            break;
        }
        let end = rest.find(|c: char| c.is_ascii_whitespace()).unwrap_or(rest.len());
        let (mut url, tail) = rest.split_at(end);
        // Una coma pegada a la URL termina el candidato sin descriptores.
        if url.ends_with(',') {
            url = url.trim_end_matches(',');
            rest = tail;
            out.push((url, Descriptor::Density(1.0)));
            continue;
        }
        let stop = tail.find(',').unwrap_or(tail.len());
        let d = trim(&tail[..stop]);
        rest = tail.get(stop + 1..).unwrap_or("");
        let num = |s: &str| s.parse::<f32>().ok().filter(|v| v.is_finite() && *v > 0.0);
        let first = d.split_ascii_whitespace().next().unwrap_or("");
        let d = if first.is_empty() {
            Some(Descriptor::Density(1.0))
        } else if let Some(w) = first.strip_suffix('w') {
            num(w).map(Descriptor::Width)
        } else if let Some(x) = first.strip_suffix('x') {
            num(x).map(Descriptor::Density)
        } else {
            None
        };
        if let Some(d) = d {
            out.push((url, d));
        }
    }
    out
}

fn pick_candidate(set: &str, sizes: Option<&str>, n: NodeId, doc: &Document, styles: &mut StyleEngine) -> Option<(String, f32)> {
    let list = candidates(set);
    let mut slot = None;
    let mut all: Vec<(&str, f32)> = list
        .into_iter()
        .map(|(u, d)| match d {
            Descriptor::Density(x) => (u, x),
            Descriptor::Width(w) => {
                let s = *slot.get_or_insert_with(|| slot_width(sizes.unwrap_or("100vw"), n, doc, styles));
                (u, w / s.max(1.0))
            }
        })
        .collect();
    all.sort_by(|a, b| a.1.total_cmp(&b.1));
    let want = styles.device().dppx;
    // La primera con detalle suficiente; con un margen, no hace falta la siguiente.
    let best = all.iter().find(|c| c.1 >= want * 0.95).or(all.last())?;
    Some((best.0.to_string(), best.1))
}

/// Ancho en px del hueco segun `sizes`.
fn slot_width(sizes: &str, n: NodeId, doc: &Document, styles: &mut StyleEngine) -> f32 {
    let view = styles.device().width;
    for part in split_top(sizes) {
        let part = trim(part);
        // El tamano es lo ultimo: una longitud o una funcion.
        let cut = if part.ends_with(')') && !part.starts_with('(') {
            let open = part.find('(').unwrap_or(0);
            part[..open].rfind(|c: char| c.is_ascii_whitespace()).map_or(0, |i| i + 1)
        } else if part.ends_with(')') {
            last_function(part)
        } else {
            part.rfind(|c: char| c.is_ascii_whitespace()).map_or(0, |i| i + 1)
        };
        let (media, size) = (trim(&part[..cut]), trim(&part[cut..]));
        if !media.is_empty() && !MediaList::parse_str(media).matches(styles.device()) {
            continue;
        }
        if size.eq_ignore_ascii_case("auto") {
            return view;
        }
        let num = |u: &str| size.strip_suffix(u).and_then(|v| v.parse::<f32>().ok());
        if let Some(v) = num("px") {
            return v;
        }
        if let Some(v) = num("vw") {
            return v * view / 100.0;
        }
        let block = rsm_css::DeclarationBlock::parse(&format!("width:{size}"), &ParseOptions::default());
        if let Some(st) = styles.computed_style(doc, &rsm_css::NoState, n, Some(&Rc::new(block)))
            && let rsm_css::values::Size::Length(l) = &st.layout.width
        {
            return l.resolve(view);
        }
    }
    view
}

/// Principio de la ultima funcion de nivel superior, como el `calc()` de `(media) calc(...)`.
fn last_function(s: &str) -> usize {
    let mut depth = 0i32;
    for (i, c) in s.char_indices().rev() {
        match c {
            ')' => depth += 1,
            '(' => depth -= 1,
            c if depth == 0 && c.is_ascii_whitespace() => return i + 1,
            _ => {}
        }
    }
    0
}

/// Partes separadas por comas que no estan entre parentesis.
fn split_top(s: &str) -> Vec<&str> {
    let (mut out, mut depth, mut start) = (Vec::new(), 0i32, 0);
    for (i, c) in s.char_indices() {
        match c {
            '(' => depth += 1,
            ')' => depth -= 1,
            ',' if depth <= 0 => {
                out.push(&s[start..i]);
                start = i + 1;
            }
            _ => {}
        }
    }
    out.push(&s[start..]);
    out
}

/// Texto alternativo reducido a una linea.
pub(crate) fn alt_text(s: &str) -> String {
    util::collapse(util::truncate(s, 4096))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn pick(html: &str, dppx: f32, width: f32) -> Option<(String, f32)> {
        let doc = rsm_html::parse_document(html, rsm_html::ParserOptions::default());
        let img = doc.descendants(doc.root()).find(|n| doc.element(*n).is_some_and(|e| e.is_html("img"))).unwrap();
        let mut s = StyleEngine::new(Device { dppx, width, ..Device::default() });
        s.restyle(&doc, &rsm_css::NoState);
        pick_source(&doc, img, &mut s)
    }

    #[test]
    fn densities() {
        let h = "<img src=a srcset='b 1.5x, c 2x,d 3x'>";
        assert_eq!(pick(h, 1.0, 800.0), Some(("b".into(), 1.5)));
        assert_eq!(pick(h, 2.0, 800.0), Some(("c".into(), 2.0)));
        assert_eq!(pick(h, 9.0, 800.0), Some(("d".into(), 3.0)));
        assert_eq!(pick("<img src=a>", 2.0, 800.0), Some(("a".into(), 1.0)));
    }

    #[test]
    fn widths_and_sizes() {
        let h = "<img srcset='s 400w, m 800w, l 1600w' sizes='(max-width: 500px) 100vw, calc(50vw - 0px)'>";
        assert_eq!(pick(h, 1.0, 800.0), Some(("s".into(), 1.0)));
        assert_eq!(pick(h, 1.0, 1600.0), Some(("m".into(), 1.0)));
        assert_eq!(pick(h, 2.0, 400.0), Some(("m".into(), 2.0)));
        assert_eq!(pick("<img srcset='s 400w, m 800w' sizes='300px'>", 1.0, 800.0).unwrap().0, "s");
    }

    #[test]
    fn picture_sources() {
        let h = "<picture><source type=image/jxl srcset=x.jxl><source media='(min-width: 900px)' srcset=big><source srcset=small><img src=z></picture>";
        assert_eq!(pick(h, 1.0, 1000.0).unwrap().0, "big");
        assert_eq!(pick(h, 1.0, 800.0).unwrap().0, "small");
        // AVIF se decodifica: su `<source>` vale.
        let h = "<picture><source type=image/jxl srcset=x.jxl><source type=' Image/AVIF ' srcset=y.avif><img src=z></picture>";
        assert_eq!(pick(h, 1.0, 800.0).unwrap().0, "y.avif");
        // Los parametros del tipo no lo hacen desconocido, como en Chrome.
        let h = "<picture><source type='image/jxl; q=1' srcset=x.jxl><source type='image/avif; foo=1' srcset=y.avif><img src=z></picture>";
        assert_eq!(pick(h, 1.0, 800.0).unwrap().0, "y.avif");
        // Los alias que Chrome tambien admite.
        for t in ["image/jpg", "image/pjpeg", "image/x-png"] {
            let h = format!("<picture><source type=image/jxl srcset=x.jxl><source type={t} srcset=y><img src=z></picture>");
            assert_eq!(pick(&h, 1.0, 800.0).unwrap().0, "y", "{t}");
        }
    }

    #[test]
    fn hostile_srcset() {
        for s in [",,,", "a b c", "a 0x", "a -1w, b NaNx", "a\u{a0}b", "x,y,z"] {
            candidates(s);
        }
        assert_eq!(candidates("a, b 2x").len(), 2);
    }
}
