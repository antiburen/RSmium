//! Pistas de texto: `TextTrackList`, `TextTrack`, `TextTrackCueList`, `TextTrackCue`, `VTTCue` y
//! `HTMLTrackElement`, la carga de los archivos WebVTT de `<track>` y que entradas estan activas
//! en cada momento ([`update`]). Las que se ven las pinta el integrador.
//!
//! No soportado: `lineAlign` y `positionAlign` (tampoco los tiene Chrome), las regiones, `::cue`,
//! la pseudoclase de idioma y las pistas de texto dentro del propio archivo de medios.

use crate::bind::*;
use crate::cx::{Cx, Res, UNDEF};
use crate::domcore;
use crate::element::this_element;
use crate::events::Tgt;
use crate::exc::dom_err;
use crate::host::{Destination, FetchRequest, MediaAction, Priority, RequestId, ResponseHead};
use crate::obj::ObjData;
use rsm_dom::{Document, NodeData, NodeId};
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_media::vtt;
use std::rc::Rc;

/// Pistas anadidas por script a un elemento, como mucho.
const MAX_ADDED_TRACKS: usize = 1024;

/// Entradas de una pista, como mucho (las de un archivo tienen el mismo tope).
const MAX_CUES: usize = vtt::MAX_CUES;

/// Entradas que se ven a la vez, como mucho.
const MAX_SHOWN: usize = 32;

/// Valores de `TextTrackKind`.
const KINDS: [&str; 5] = ["subtitles", "captions", "descriptions", "chapters", "metadata"];

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Mode {
    Disabled,
    Hidden,
    Showing,
}

impl Mode {
    const ALL: [(Mode, &'static str); 3] = [(Mode::Disabled, "disabled"), (Mode::Hidden, "hidden"), (Mode::Showing, "showing")];

    fn name(self) -> &'static str {
        Mode::ALL.iter().find(|m| m.0 == self).map_or("disabled", |m| m.1)
    }
}

/// `readyState` de un `<track>`.
const NONE: u8 = 0;
const LOADING: u8 = 1;
const LOADED: u8 = 2;
const ERROR: u8 = 3;

/// `TextTrackList` de un elemento de medios y las pistas que se le anadieron por script.
struct ListData {
    media: NodeId,
    added: Vec<u64>,
}

/// Una `TextTrack`. Las de un `<track>` leen su tipo, etiqueta e idioma del elemento.
struct TrackData {
    el: Option<NodeId>,
    /// Elemento de medios de una pista anadida por script.
    media: Option<NodeId>,
    kind: String,
    label: String,
    language: String,
    mode: Mode,
    /// Un script ya puso el modo: la seleccion de `default` no lo cambia.
    configured: bool,
    /// El elemento de medios cuya lista ya aviso de esta pista (`addtrack`).
    announced: Option<NodeId>,
    /// Entradas en su orden: antes la que empieza antes, despues la que acaba despues y, si
    /// empatan, la que se anadio antes.
    cues: Vec<u64>,
    active: Vec<u64>,
    /// De un `<track>`: en que esta su archivo, cual es y que entradas vinieron de el.
    ready: u8,
    url: String,
    /// El `src` tal como estaba al pedirlo: al cambiar, sus entradas dejan de estar ya.
    src: String,
    loaded: Vec<u64>,
}

struct CueData {
    id: String,
    start: f64,
    end: f64,
    pause_on_exit: bool,
    settings: vtt::Settings,
    text: String,
    /// La pista que la tiene (0: ninguna).
    track: u64,
    /// Orden en que entro en su pista.
    serial: u64,
}

/// `TextTrackCueList`: todas las entradas de una pista o solo las activas.
struct CueListData {
    track: u64,
    active: bool,
}

/// Una entrada que se ve sobre el video.
#[derive(Clone, Debug, PartialEq)]
pub struct ShownCue {
    /// El identificador, para `::cue(#...)`.
    pub id: String,
    pub settings: vtt::Settings,
    pub text: String,
    /// El momento del video visto por las marcas de tiempo del texto, para `::cue(:past)` y
    /// `:future`: la ultima alcanzada, o un poco mas si ya se dejo atras. Solo cambia en ellas.
    pub position: f64,
}

/// Lo que hay que saber de las pistas de un elemento despues de [`update`].
#[derive(Debug, Default)]
pub struct CueState {
    /// Las entradas que se ven, en su orden.
    pub shown: Vec<ShownCue>,
    /// El primer momento del medio en que cambia algo.
    pub next: Option<f64>,
    /// Hay alguna pista activada: hay que seguir llamando.
    pub watch: bool,
    /// Las pistas de subtitulos, para el menu de los controles, en el orden de la lista.
    pub choices: Vec<TrackChoice>,
}

/// Una pista de subtitulos que se puede elegir.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct TrackChoice {
    /// Su `label` o, sin el, su idioma; vacio si no tiene ninguno.
    pub name: String,
    pub showing: bool,
}

fn data<T: 'static, R>(cx: &Cx, d: u64, f: impl FnOnce(&mut T) -> R) -> Option<R> {
    cx.s.borrow_mut().objs.get_mut(d).and_then(ObjData::area_mut::<T>).map(f)
}

/// El `this` como objeto con datos `T`, o `TypeError` si no lo es.
fn this<T: 'static>(cx: &Cx, rt: &mut Runtime, v: Value) -> Res<u64> {
    match cx.obj_data(rt, v) {
        Some(d) if cx.s.borrow().objs.get(d).and_then(ObjData::area::<T>).is_some() => Ok(d),
        _ => Err(cx.type_error(rt, "Illegal invocation")),
    }
}

fn media_element(doc: &Document, n: NodeId) -> bool {
    doc.element(n).is_some_and(|e| e.is_html("audio") || e.is_html("video"))
}

/// El elemento de medios de una pista.
fn media_of(cx: &Cx, track: u64) -> Option<NodeId> {
    let (el, media) = data::<TrackData, _>(cx, track, |t| (t.el, t.media))?;
    media.or_else(|| {
        let doc = cx.doc();
        doc.get(el?).and_then(|n| n.parent()).filter(|p| media_element(&doc, *p))
    })
}

/// Las pistas o las entradas de `media` cambiaron: el integrador vuelve a llamar a [`update`].
fn changed(cx: &Cx, media: Option<NodeId>) {
    if let Some(n) = media {
        cx.with_host(|h, d| h.text_tracks_changed(d, n));
    }
}

/// Enganche de `transplant`: los objetos de las pistas que citan nodos.
pub(crate) fn cites_node(o: &ObjData, cites: &dyn Fn(&NodeId) -> bool) -> bool {
    if let Some(l) = o.area::<ListData>() {
        return cites(&l.media);
    }
    o.area::<TrackData>().is_some_and(|t| t.el.as_ref().is_some_and(cites) || t.media.as_ref().is_some_and(cites))
}

/// `kind` de un `<track>`: subtitulos si falta y metadatos si no es valido.
fn element_kind(doc: &Document, el: NodeId) -> String {
    match domcore::get_attr(doc, el, "kind").map(|k| k.to_ascii_lowercase()) {
        None => "subtitles".into(),
        Some(k) if KINDS.contains(&k.as_str()) => k,
        Some(_) => "metadata".into(),
    }
}

/// La `TextTrackList` de un elemento de medios: siempre la misma.
pub(crate) fn text_tracks(cx: &Cx, rt: &mut Runtime, n: NodeId) -> HostResult {
    let w = cx.wrap(rt, n)?;
    let v = cx.slot_get(rt, w, "textTracks")?;
    if v.is_object() {
        return Ok(v);
    }
    let c = cx.c().get("TextTrackList");
    let list = cx.new_obj(rt, c, ObjData::area_new(ListData { media: n, added: Vec::new() }))?;
    cx.slot_set(rt, list, "el", w)?;
    cx.slot_set(rt, w, "textTracks", list)?;
    Ok(list)
}

fn new_track(cx: &Cx, rt: &mut Runtime, el: Option<NodeId>, media: Option<NodeId>, names: [String; 3], mode: Mode) -> HostResult {
    let [kind, label, language] = names;
    let c = cx.c().get("TextTrack");
    let t = TrackData {
        el,
        media,
        kind,
        label,
        language,
        mode,
        configured: false,
        announced: None,
        cues: Vec::new(),
        active: Vec::new(),
        ready: NONE,
        url: String::new(),
        src: String::new(),
        loaded: Vec::new(),
    };
    cx.new_obj(rt, c, ObjData::area_new(t))
}

/// El modo que pide `default`: los subtitulos se muestran y el resto queda oculto.
fn default_mode(cx: &Cx, el: NodeId) -> Mode {
    let d = cx.doc();
    match domcore::get_attr(&d, el, "default") {
        Some(_) if matches!(element_kind(&d, el).as_str(), "subtitles" | "captions") => Mode::Showing,
        Some(_) => Mode::Hidden,
        None => Mode::Disabled,
    }
}

fn media_parent(cx: &Cx, el: NodeId) -> Option<NodeId> {
    let d = cx.doc();
    d.get(el).and_then(|n| n.parent()).filter(|p| d.element(*p).is_some_and(|e| e.is_html("audio") || e.is_html("video")))
}

fn parsing(cx: &Cx) -> bool {
    cx.page.borrow().ready_state == "loading"
}

/// `textTracks`: la lista de `media`. Mientras el documento se lee, pedirla ya encola los avisos
/// de sus pistas, para quien solo pone un escuchador.
pub(crate) fn text_tracks_of(cx: &Cx, rt: &mut Runtime, media: NodeId) -> HostResult {
    let list = text_tracks(cx, rt, media)?;
    if parsing(cx) {
        let d = this::<ListData>(cx, rt, list)?;
        list_items(cx, rt, d)?;
    }
    Ok(list)
}

/// Encola `addtrack` en la lista de `media` para la pista `t` (`v`), una vez por elemento.
fn announce(cx: &Cx, rt: &mut Runtime, media: NodeId, v: Value, t: u64) -> Res<()> {
    let fresh = data::<TrackData, _>(cx, t, |x| x.announced.replace(media) != Some(media));
    if fresh == Some(true) {
        let list = text_tracks(cx, rt, media)?;
        queue_on(cx, rt, list, "addtrack", Some(v));
    }
    Ok(())
}

/// Un script metio el `<track>` `el` en `parent` o lo saco de el.
#[doc(hidden)] // interno de rsm-webapi
pub fn track_moved(cx: &Cx, rt: &mut Runtime, el: NodeId, parent: NodeId) -> Res<()> {
    if !media_element(&cx.doc(), parent) {
        return Ok(());
    }
    if media_parent(cx, el) == Some(parent) { track_inserted(cx, rt, el, parent) } else { track_removed(cx, rt, el, parent) }
}

/// La pista del `<track>` `el` deja la lista de `media`, que avisa con `removetrack`; sus entradas
/// dejan de estar activas, sin mas avisos. El objeto conserva su modo y sus entradas.
fn track_removed(cx: &Cx, rt: &mut Runtime, el: NodeId, media: NodeId) -> Res<()> {
    let list = text_tracks(cx, rt, media)?;
    let v = element_track(cx, rt, el)?;
    let t = this::<TrackData>(cx, rt, v)?;
    data::<TrackData, _>(cx, t, |x| {
        x.announced = None;
        x.active.clear();
    });
    queue_on(cx, rt, list, "removetrack", Some(v));
    changed(cx, Some(media));
    Ok(())
}

/// Como en Chrome, la pista de un `<track>` que mete un script entra desactivada y la seleccion
/// de `default` llega en una tarea posterior; la lista avisa con `addtrack`.
fn track_inserted(cx: &Cx, rt: &mut Runtime, el: NodeId, media: NodeId) -> Res<()> {
    let w = cx.wrap(rt, el)?;
    let fresh = !cx.slot_get(rt, w, "track")?.is_object();
    let v = element_track(cx, rt, el)?;
    let t = this::<TrackData>(cx, rt, v)?;
    announce(cx, rt, media, v, t)?;
    if fresh && data::<TrackData, _>(cx, t, |x| std::mem::replace(&mut x.mode, Mode::Disabled) != Mode::Disabled) == Some(true) {
        let keep = rt.root(v);
        crate::eventloop::queue_task(
            cx,
            Box::new(move |cx, rt| {
                let v = keep.get(rt);
                let t = this::<TrackData>(cx, rt, v)?;
                if data::<TrackData, _>(cx, t, |x| x.configured) == Some(false) {
                    let mode = default_mode(cx, el);
                    set_mode(cx, rt, t, mode)?;
                }
                Ok(())
            }),
        );
    }
    Ok(())
}

/// La pista de un `<track>`: siempre la misma.
fn element_track(cx: &Cx, rt: &mut Runtime, el: NodeId) -> HostResult {
    let w = cx.wrap(rt, el)?;
    let v = cx.slot_get(rt, w, "track")?;
    if v.is_object() {
        return Ok(v);
    }
    let mode = default_mode(cx, el);
    let t = new_track(cx, rt, Some(el), None, Default::default(), mode)?;
    cx.slot_set(rt, t, "el", w)?;
    cx.slot_set(rt, w, "track", t)?;
    Ok(t)
}

/// `addTextTrack`.
pub(crate) fn add_text_track(cx: &Cx, rt: &mut Runtime, n: NodeId, call: &CallInfo) -> HostResult {
    need(cx, rt, call, 1, "addTextTrack")?;
    let kind = arg_str(cx, rt, call, 0)?;
    if !KINDS.contains(&kind.as_str()) {
        let m = format!("Failed to execute 'addTextTrack' on 'HTMLMediaElement': The provided value '{kind}' is not a valid enum value of type TextTrackKind.");
        return Err(cx.type_error(rt, &m));
    }
    let label = if call.arg(1).is_undefined() { String::new() } else { to_str(cx, rt, call.arg(1))? };
    let language = if call.arg(2).is_undefined() { String::new() } else { to_str(cx, rt, call.arg(2))? };
    let list = text_tracks(cx, rt, n)?;
    let ld = this::<ListData>(cx, rt, list)?;
    if data::<ListData, _>(cx, ld, |l| l.added.len()).unwrap_or(0) >= MAX_ADDED_TRACKS {
        return Err(dom_err(cx, rt, "QuotaExceededError", "Too many text tracks."));
    }
    let t = new_track(cx, rt, None, Some(n), [kind, label, language], Mode::Hidden)?;
    let td = this::<TrackData>(cx, rt, t)?;
    data::<ListData, _>(cx, ld, |l| l.added.push(td));
    cx.slot_set(rt, list, &format!("t{td}"), t)?;
    queue_on(cx, rt, list, "addtrack", Some(t));
    changed(cx, Some(n));
    Ok(t)
}

/// Pistas de una lista, en orden: las de los `<track>` hijos y despues las anadidas.
fn list_items(cx: &Cx, rt: &mut Runtime, d: u64) -> Res<Vec<Value>> {
    let Some((media, added)) = data::<ListData, _>(cx, d, |l| (l.media, l.added.clone())) else { return Ok(Vec::new()) };
    let els: Vec<NodeId> = {
        let doc = cx.doc();
        doc.children(media).filter(|c| doc.element(*c).is_some_and(|e| e.is_html("track"))).collect()
    };
    let mut out = Vec::with_capacity(els.len() + added.len());
    for el in els {
        let v = element_track(cx, rt, el)?;
        // Las del analizador se anuncian como en Chrome: el aviso se encola al meterlas, asi
        // que solo lo oye quien escucha mientras el documento aun se lee.
        let t = this::<TrackData>(cx, rt, v)?;
        if parsing(cx) {
            announce(cx, rt, media, v, t)?;
        } else {
            data::<TrackData, _>(cx, t, |x| x.announced = Some(media));
        }
        out.push(v);
    }
    let list = text_tracks(cx, rt, media)?;
    for t in added {
        let v = cx.slot_get(rt, list, &format!("t{t}"))?;
        if v.is_object() {
            out.push(v);
        }
    }
    Ok(out)
}

/// Encola un evento en un objeto (lista, pista o entrada), con `track` si es de una lista.
fn queue_on(cx: &Cx, rt: &mut Runtime, on: Value, ty: &'static str, track: Option<Value>) {
    let r = rt.root(on);
    let t = track.map(|t| rt.root(t));
    crate::eventloop::queue_task(
        cx,
        Box::new(move |cx, rt| {
            let on = r.get(rt);
            let target = crate::events::target_of(cx, rt, on)?;
            let class = if t.is_some() { "TrackEvent" } else { "Event" };
            let (ev, ed) = crate::events::new_event(cx, rt, class, ty, false, false)?;
            crate::events::with_event(cx, ed, |e| e.trusted = true);
            if let Some(t) = &t {
                let t = t.get(rt);
                cx.slot_set(rt, ev, "track", t)?;
            }
            crate::events::dispatch(cx, rt, target, on, ev, ed)?;
            Ok(())
        }),
    );
}

// ---- entradas ----

/// Clave de orden de una entrada.
fn key(cx: &Cx, cue: u64) -> (f64, f64, u64) {
    data::<CueData, _>(cx, cue, |c| (c.start, -c.end, c.serial)).unwrap_or((0.0, 0.0, 0))
}

fn before(a: (f64, f64, u64), b: (f64, f64, u64)) -> std::cmp::Ordering {
    a.0.total_cmp(&b.0).then(a.1.total_cmp(&b.1)).then(a.2.cmp(&b.2))
}

/// Pone `cue` (ya con sus datos) en la lista de `track`, en su sitio.
fn place(cx: &Cx, track: u64, cue: u64) {
    let cues = data::<TrackData, _>(cx, track, |t| t.cues.clone()).unwrap_or_default();
    let k = key(cx, cue);
    let at = cues.partition_point(|c| before(key(cx, *c), k).is_lt());
    data::<TrackData, _>(cx, track, |t| t.cues.insert(at, cue));
}

/// Anade la entrada `v` a la pista `tv`, quitandola antes de la que la tuviera.
fn add_cue(cx: &Cx, rt: &mut Runtime, tv: Value, v: Value) -> Res<()> {
    let t = this::<TrackData>(cx, rt, tv)?;
    let c = this::<CueData>(cx, rt, v)?;
    let old = data::<CueData, _>(cx, c, |c| c.track).unwrap_or(0);
    if old != 0 {
        let holder = cx.slot_get(rt, v, "track")?;
        take_cue(cx, rt, holder, v, old, c)?;
    }
    if data::<TrackData, _>(cx, t, |t| t.cues.len()).unwrap_or(0) >= MAX_CUES {
        return Err(dom_err(cx, rt, "QuotaExceededError", "Too many cues."));
    }
    let serial = {
        let mut p = cx.page.borrow_mut();
        p.media.cue_serial += 1;
        p.media.cue_serial
    };
    data::<CueData, _>(cx, c, |c| (c.track, c.serial) = (t, serial));
    place(cx, t, c);
    cx.slot_set(rt, tv, &format!("c{c}"), v)?;
    cx.slot_set(rt, v, "track", tv)?;
    changed(cx, media_of(cx, t));
    Ok(())
}

fn take_cue(cx: &Cx, rt: &mut Runtime, tv: Value, v: Value, t: u64, c: u64) -> Res<()> {
    data::<TrackData, _>(cx, t, |t| {
        t.cues.retain(|x| *x != c);
        t.active.retain(|x| *x != c);
        t.loaded.retain(|x| *x != c);
    });
    data::<CueData, _>(cx, c, |c| c.track = 0);
    cx.slot_set(rt, v, "track", Value::NULL)?;
    cx.slot_set(rt, tv, &format!("c{c}"), Value::UNDEFINED)?;
    changed(cx, media_of(cx, t));
    Ok(())
}

/// Cambia un dato de la entrada `this` y, si esta en una pista, la recoloca.
fn edit(cx: &Cx, rt: &mut Runtime, v: Value, f: impl FnOnce(&mut CueData)) -> Res<()> {
    let c = this::<CueData>(cx, rt, v)?;
    let Some(t) = data::<CueData, _>(cx, c, |x| {
        f(x);
        x.track
    }) else {
        return Ok(());
    };
    if t != 0 {
        data::<TrackData, _>(cx, t, |t| t.cues.retain(|x| *x != c));
        place(cx, t, c);
        changed(cx, media_of(cx, t));
    }
    Ok(())
}

fn read<R>(cx: &Cx, rt: &mut Runtime, v: Value, f: impl FnOnce(&CueData) -> R) -> Res<R> {
    let c = this::<CueData>(cx, rt, v)?;
    Ok(data::<CueData, _>(cx, c, |x| f(x)).expect("comprobado por `this`"))
}

/// `startTime` (finito) y `endTime` (puede ser infinito).
fn time(cx: &Cx, rt: &mut Runtime, v: Value, end: bool, what: &str) -> Res<f64> {
    let x = to_num(cx, rt, v)?;
    if x.is_nan() || x == f64::NEG_INFINITY || (!end && !x.is_finite()) {
        return Err(cx.type_error(rt, &format!("Failed to {what}: The provided double value is non-finite.")));
    }
    Ok(x)
}

/// `position` y `line` aceptan un numero o `auto`.
fn auto_or(cx: &Cx, rt: &mut Runtime, v: Value, name: &str) -> Res<Option<f64>> {
    if rt.type_of(v) == rsm_js::ValueType::Number {
        let x = to_num(cx, rt, v)?;
        if x.is_finite() {
            return Ok(Some(x));
        }
        return Err(cx.type_error(rt, &format!("Failed to set the '{name}' property on 'VTTCue': The provided double value is non-finite.")));
    }
    let s = to_str(cx, rt, v)?;
    if s == "auto" {
        return Ok(None);
    }
    Err(cx.type_error(rt, &format!("Failed to set the '{name}' property on 'VTTCue': The provided value '{s}' is not a valid enum value of type AutoKeyword.")))
}

fn percent(cx: &Cx, rt: &mut Runtime, x: f64, name: &str) -> Res<f64> {
    if (0.0..=100.0).contains(&x) {
        return Ok(x);
    }
    Err(dom_err(cx, rt, "IndexSizeError", &format!("Failed to set the '{name}' property on 'VTTCue': The value provided ({x}) is outside the range [0, 100].")))
}

fn new_cue(cx: &Cx, rt: &mut Runtime, cue: CueData) -> HostResult {
    let c = cx.c().get("VTTCue");
    cx.new_obj(rt, c, ObjData::area_new(cue))
}

/// `getCueAsHTML`: el texto de la entrada como un fragmento, igual que Chrome.
fn fragment(cx: &Cx, rt: &mut Runtime, text: &str) -> HostResult {
    let tree = vtt::cue_tree(text);
    domcore::check_capacity(cx, rt, text.len() + 1)?;
    let root = cx.doc_mut().create(NodeData::DocumentFragment);
    cx.s.borrow_mut().pending_free.push(root);
    append_nodes(cx, rt, root, &tree)?;
    // Una entrada sin texto da un nodo de texto vacio (como Chrome).
    if text.is_empty() {
        let n = cx.doc_mut().create(NodeData::Text(String::new()));
        domcore::append(cx, rt, n, root)?;
    }
    cx.wrap(rt, root)
}

fn append_nodes(cx: &Cx, rt: &mut Runtime, parent: NodeId, nodes: &[vtt::Node]) -> Res<()> {
    for node in nodes {
        match node {
            vtt::Node::Text(t) => {
                let n = cx.doc_mut().create(NodeData::Text(t.clone()));
                domcore::append(cx, rt, n, parent)?;
            }
            vtt::Node::Time(t) => {
                let seconds = vtt::timestamp(t).unwrap_or(0.0);
                let ms = (seconds * 1000.0).round() as u64;
                let data = format!("{:02}:{:02}:{:02}.{:03}", ms / 3_600_000, ms / 60_000 % 60, ms / 1000 % 60, ms % 1000);
                let n = cx.doc_mut().create(NodeData::ProcessingInstruction { target: "timestamp".into(), data: data.into() });
                domcore::append(cx, rt, n, parent)?;
            }
            vtt::Node::Element { tag, classes, annotation, children } => {
                let (name, attr) = match tag {
                    vtt::Tag::Class => ("span", None),
                    vtt::Tag::Italic => ("i", None),
                    vtt::Tag::Bold => ("b", None),
                    vtt::Tag::Underline => ("u", None),
                    vtt::Tag::Ruby => ("ruby", None),
                    vtt::Tag::RubyText => ("rt", None),
                    vtt::Tag::Voice => ("span", Some("title")),
                    vtt::Tag::Lang => ("span", Some("lang")),
                };
                let n = domcore::create_element(cx, rt, rsm_dom::Namespace::Html, name)?;
                if let Some(a) = attr {
                    domcore::set_attribute(cx, rt, n, None, None, a, annotation)?;
                }
                if !classes.is_empty() {
                    domcore::set_attribute(cx, rt, n, None, None, "class", &classes.join(" "))?;
                }
                append_nodes(cx, rt, n, children)?;
                domcore::append(cx, rt, n, parent)?;
            }
        }
    }
    Ok(())
}

// ---- carga de `<track>` ----

/// Pide el archivo de la pista si esta activada y aun no se pidio (o cambio de direccion).
fn load(cx: &Cx, rt: &mut Runtime, tv: Value, t: u64, media: NodeId) -> Res<()> {
    let Some(Some(el)) = data::<TrackData, _>(cx, t, |x| (x.mode != Mode::Disabled).then_some(x.el).flatten()) else { return Ok(()) };
    let (src, cors) = {
        let d = cx.doc();
        (domcore::get_attr(&d, el, "src").unwrap_or_default(), domcore::get_attr(&d, media, "crossorigin"))
    };
    let url = if src.is_empty() { None } else { crate::page::resolve(cx, &src).map(|u| u.as_str().to_string()) };
    let key = url.clone().unwrap_or_else(|| "-".into());
    if data::<TrackData, _>(cx, t, |x| x.url == key && x.ready != NONE).unwrap_or(true) {
        return Ok(());
    }
    // Las entradas del archivo anterior se van con el.
    for c in data::<TrackData, _>(cx, t, |x| x.loaded.clone()).unwrap_or_default() {
        let v = cx.slot_get(rt, tv, &format!("c{c}"))?;
        if v.is_object() {
            take_cue(cx, rt, tv, v, t, c)?;
        }
    }
    data::<TrackData, _>(cx, t, |x| (x.url, x.ready) = (key, LOADING));
    data::<TrackData, _>(cx, t, |x| x.src = src);
    let id = url.filter(|u| crate::csp::check_media(cx, u)).and_then(|url| {
        let request = FetchRequest {
            url,
            method: "GET".into(),
            headers: Vec::new(),
            body: None,
            files: Vec::new(),
            // Sin `crossorigin` en el elemento de medios, solo del mismo origen.
            mode: if cors.is_some() { "cors".into() } else { "same-origin".into() },
            credentials: if cors.as_deref().is_some_and(|c| c.eq_ignore_ascii_case("use-credentials")) { "include".into() } else { "same-origin".into() },
            cache: "default".into(),
            redirect: "follow".into(),
            referrer_policy: String::new(),
            integrity: String::new(),
            keepalive: false,
            destination: Destination::Empty,
            csp_src: crate::csp::media_lists(cx),
            paced: false,
            priority: Priority::Auto,
            progress: false,
        };
        cx.host().fetch(request)
    });
    match id {
        Some(id) => {
            let root = rt.root(tv);
            cx.page.borrow_mut().media.track_fetches.insert(id, crate::areas::TrackFetch { track: root, bytes: Vec::new(), status: 0 });
        }
        None => finish(cx, rt, tv, t, None)?,
    }
    Ok(())
}

/// El archivo llego (o fallo): crea sus entradas y avisa al `<track>`.
fn finish(cx: &Cx, rt: &mut Runtime, tv: Value, t: u64, bytes: Option<&[u8]>) -> Res<()> {
    let cues = bytes.and_then(vtt::parse);
    let ok = cues.is_some();
    for c in cues.unwrap_or_default() {
        let cue = CueData { id: c.id, start: c.start, end: c.end, pause_on_exit: false, settings: c.settings, text: c.text, track: 0, serial: 0 };
        let v = new_cue(cx, rt, cue)?;
        add_cue(cx, rt, tv, v)?;
        let d = this::<CueData>(cx, rt, v)?;
        data::<TrackData, _>(cx, t, |x| x.loaded.push(d));
    }
    let Some(el) = data::<TrackData, _>(cx, t, |x| {
        x.ready = if ok { LOADED } else { ERROR };
        x.el
    }) else {
        return Ok(());
    };
    if let Some(el) = el {
        crate::eventloop::queue_fire(cx, rt, Tgt::Node(el), if ok { "load" } else { "error" }, false, false)?;
    }
    changed(cx, media_of(cx, t));
    Ok(())
}

/// Cabecera de una respuesta: devuelve si la peticion era de una pista.
#[doc(hidden)] // interno de rsm-webapi
pub fn fetch_head(cx: &Cx, id: RequestId, head: &ResponseHead) -> bool {
    match cx.page.borrow_mut().media.track_fetches.get_mut(&id) {
        Some(f) => {
            f.status = if head.response_type == "opaque" { u16::MAX } else { head.status };
            true
        }
        None => false,
    }
}

#[doc(hidden)] // interno de rsm-webapi
pub fn fetch_data(cx: &Cx, id: RequestId, bytes: &[u8]) -> bool {
    match cx.page.borrow_mut().media.track_fetches.get_mut(&id) {
        Some(f) => {
            if f.bytes.len() + bytes.len() <= vtt::MAX_FILE {
                f.bytes.extend_from_slice(bytes);
            } else {
                f.status = u16::MAX;
            }
            true
        }
        None => false,
    }
}

#[doc(hidden)] // interno de rsm-webapi
pub fn fetch_done(cx: &Cx, rt: &mut Runtime, id: RequestId, ok: bool) -> Res<bool> {
    let Some(f) = cx.page.borrow_mut().media.track_fetches.remove(&id) else { return Ok(false) };
    let tv = f.track.get(rt);
    let t = this::<TrackData>(cx, rt, tv)?;
    let good = ok && (f.status == 0 || (200..300).contains(&f.status));
    finish(cx, rt, tv, t, good.then_some(&f.bytes[..]))?;
    Ok(true)
}

// ---- elegir en los controles ----

/// Pistas que ofrece el menu, como mucho.
const MAX_CHOICES: usize = 64;

fn subtitles(cx: &Cx, el: Option<NodeId>, kind: &str) -> bool {
    let kind = el.map_or_else(|| kind.to_string(), |el| element_kind(&cx.doc(), el));
    matches!(kind.as_str(), "subtitles" | "captions")
}

fn name_of(cx: &Cx, t: u64, el: Option<NodeId>) -> String {
    let (mut label, language) = match el {
        Some(el) => {
            let d = cx.doc();
            (domcore::get_attr(&d, el, "label").unwrap_or_default(), domcore::get_attr(&d, el, "srclang").unwrap_or_default())
        }
        None => data::<TrackData, _>(cx, t, |x| (x.label.clone(), x.language.clone())).unwrap_or_default(),
    };
    if label.is_empty() {
        label = language;
    }
    label.chars().take(80).collect()
}

/// El usuario eligio en los controles de `media` la pista de subtitulos `index` (la cuenta de
/// [`CueState::choices`]), o ninguna: la elegida se ensena y las que se ensenaban se apagan.
#[doc(hidden)] // interno de rsm-webapi
pub fn choose(cx: &Cx, rt: &mut Runtime, media: NodeId, index: Option<usize>) -> Res<()> {
    let list = text_tracks(cx, rt, media)?;
    let ld = this::<ListData>(cx, rt, list)?;
    let mut at = 0;
    for tv in list_items(cx, rt, ld)? {
        let t = this::<TrackData>(cx, rt, tv)?;
        let Some((mode, el, kind)) = data::<TrackData, _>(cx, t, |x| (x.mode, x.el, x.kind.clone())) else { continue };
        if !subtitles(cx, el, &kind) {
            continue;
        }
        if index == Some(at) {
            set_mode(cx, rt, t, Mode::Showing)?;
        } else if mode == Mode::Showing {
            set_mode(cx, rt, t, Mode::Disabled)?;
        }
        at += 1;
    }
    Ok(())
}

/// Cambia el modo de la pista `t`, con su aviso en la lista.
fn set_mode(cx: &Cx, rt: &mut Runtime, t: u64, mode: Mode) -> Res<()> {
    let changes = data::<TrackData, _>(cx, t, |x| {
        x.configured = true;
        let was = std::mem::replace(&mut x.mode, mode);
        if mode == Mode::Disabled {
            x.active.clear();
        }
        was != mode
    });
    if changes == Some(true) {
        let media = media_of(cx, t);
        if let Some(m) = media {
            let list = text_tracks(cx, rt, m)?;
            queue_on(cx, rt, list, "change", None);
        }
        changed(cx, media);
    }
    Ok(())
}

// ---- que esta activo ----

/// `now` visto por las marcas de tiempo `marks` de una entrada ([`ShownCue::position`]).
fn position(marks: &[f64], now: f64) -> f64 {
    let last = marks.iter().copied().filter(|t| *t <= now).fold(f64::NEG_INFINITY, f64::max);
    if now > last && last.is_finite() { last.next_up() } else { last }
}

/// Avanza las pistas del elemento de medios `media` hasta `now` (su posicion, `None` sin datos):
/// pide los archivos que falten, activa y desactiva entradas con sus eventos (`enter`, `exit`,
/// `cuechange`) y dice que se ve. `playing`: se llego reproduciendo, no de un salto.
pub fn update(cx: &Cx, rt: &mut Runtime, media: NodeId, now: Option<f64>, playing: bool) -> Res<CueState> {
    let mut state = CueState::default();
    let list = text_tracks(cx, rt, media)?;
    let ld = this::<ListData>(cx, rt, list)?;
    let last = cx.page.borrow().media.last_time.get(&media).copied();
    if let Some(t) = now {
        cx.page.borrow_mut().media.last_time.insert(media, t);
    }
    let mut shown: Vec<((f64, f64, u64), ShownCue)> = Vec::new();
    let mut pause = false;
    for tv in list_items(cx, rt, ld)? {
        let t = this::<TrackData>(cx, rt, tv)?;
        load(cx, rt, tv, t, media)?;
        let Some((mode, cues, old, el, kind)) = data::<TrackData, _>(cx, t, |x| (x.mode, x.cues.clone(), x.active.clone(), x.el, x.kind.clone())) else {
            continue;
        };
        if state.choices.len() < MAX_CHOICES && subtitles(cx, el, &kind) {
            state.choices.push(TrackChoice { name: name_of(cx, t, el), showing: mode == Mode::Showing });
        }
        if mode == Mode::Disabled {
            data::<TrackData, _>(cx, t, |x| x.active.clear());
            continue;
        }
        state.watch = true;
        let Some(now) = now else {
            data::<TrackData, _>(cx, t, |x| x.active.clear());
            continue;
        };
        // (momento, orden, entrada, entra)
        let mut events: Vec<(f64, usize, u64, bool)> = Vec::new();
        let mut active = Vec::new();
        for (i, c) in cues.iter().enumerate() {
            let Some((start, end, poe)) = data::<CueData, _>(cx, *c, |x| (x.start, x.end, x.pause_on_exit)) else { continue };
            for edge in [start, end] {
                if edge > now && edge.is_finite() {
                    state.next = Some(state.next.map_or(edge, |n: f64| n.min(edge)));
                }
            }
            let is = start <= now && now < end;
            let was = old.contains(c);
            // Una entrada que empezo y acabo entre dos pasos tambien avisa.
            let missed = !is && !was && playing && last.is_some_and(|l| start > l && end <= now);
            if is {
                active.push(*c);
            }
            if (is && !was) || missed {
                events.push((start, i, *c, true));
            }
            if (was && !is) || missed {
                events.push((end, i, *c, false));
                pause |= poe && playing;
            }
        }
        // Las activas que ya no estan en la lista salieron al quitarlas: sin aviso.
        let differs = !events.is_empty() || old.len() != active.len();
        data::<TrackData, _>(cx, t, |x| x.active.clone_from(&active));
        events.sort_by(|a, b| a.0.total_cmp(&b.0).then(a.1.cmp(&b.1)).then(b.3.cmp(&a.3)));
        for (_, _, c, enter) in events {
            let v = cx.slot_get(rt, tv, &format!("c{c}"))?;
            if v.is_object() {
                queue_on(cx, rt, v, if enter { "enter" } else { "exit" }, None);
            }
        }
        if differs {
            queue_on(cx, rt, tv, "cuechange", None);
            if let Some(el) = el {
                crate::eventloop::queue_fire(cx, rt, Tgt::Node(el), "cuechange", false, false)?;
            }
        }
        let kind = el.map_or(kind, |el| element_kind(&cx.doc(), el));
        if mode == Mode::Showing && matches!(kind.as_str(), "subtitles" | "captions") {
            for c in active {
                let k = key(cx, c);
                let cue = data::<CueData, _>(cx, c, |x| ShownCue { id: x.id.clone(), settings: x.settings, text: x.text.clone(), position: f64::NEG_INFINITY });
                if let Some(mut s) = cue {
                    let mut marks = Vec::new();
                    if s.text.contains('<') {
                        vtt::cue_times(&vtt::cue_tree(&s.text), &mut marks);
                    }
                    for t in &marks {
                        if *t > now {
                            state.next = Some(state.next.map_or(*t, |n: f64| n.min(*t)));
                        }
                    }
                    s.position = position(&marks, now);
                    shown.push((k, s));
                }
            }
        }
    }
    if pause {
        cx.with_host(|h, d| h.media_action(d, media, MediaAction::Pause));
    }
    shown.sort_by(|a, b| before(a.0, b.0));
    shown.truncate(MAX_SHOWN);
    state.shown = shown.into_iter().map(|s| s.1).collect();
    Ok(state)
}

// ---- objetos ----

fn track_of<R>(cx: &Cx, rt: &mut Runtime, v: Value, f: impl FnOnce(&TrackData) -> R) -> Res<R> {
    let t = this::<TrackData>(cx, rt, v)?;
    Ok(data::<TrackData, _>(cx, t, |x| f(x)).expect("comprobado por `this`"))
}

/// Un atributo de la pista: el del `<track>` o el guardado.
fn track_text(what: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let (el, own) = track_of(cx, rt, call.this, |t| {
            let own = match what {
                "kind" => t.kind.clone(),
                "label" => t.label.clone(),
                "language" => t.language.clone(),
                _ => String::new(),
            };
            (t.el, own)
        })?;
        let v = match el {
            Some(el) => {
                let d = cx.doc();
                match what {
                    "kind" => element_kind(&d, el),
                    "label" => domcore::get_attr(&d, el, "label").unwrap_or_default(),
                    "language" => domcore::get_attr(&d, el, "srclang").unwrap_or_default(),
                    "id" => domcore::get_attr(&d, el, "id").unwrap_or_default(),
                    _ => String::new(),
                }
            }
            None => own,
        };
        sv(rt, &v)
    }
}

/// `cues` y `activeCues`: nulas con la pista desactivada; si no, siempre la misma lista.
fn track_cues(slot: &'static str) -> impl Fn(&Cx, &mut Runtime, &CallInfo) -> HostResult {
    move |cx, rt, call| {
        let t = this::<TrackData>(cx, rt, call.this)?;
        if data::<TrackData, _>(cx, t, |x| x.mode == Mode::Disabled).unwrap_or(true) {
            return Ok(Value::NULL);
        }
        let v = cx.slot_get(rt, call.this, slot)?;
        if v.is_object() {
            return Ok(v);
        }
        let c = cx.c().get("TextTrackCueList");
        let l = cx.new_obj(rt, c, ObjData::area_new(CueListData { track: t, active: slot == "activeCues" }))?;
        cx.slot_set(rt, call.this, slot, l)?;
        Ok(l)
    }
}

/// Las entradas de una `TextTrackCueList`. Si el `src` del `<track>` ya no es el del archivo
/// cargado, las de ese archivo no estan (se quitan del todo al pedir el nuevo).
fn listed(cx: &Cx, list: u64) -> Vec<u64> {
    let Some((t, active)) = data::<CueListData, _>(cx, list, |l| (l.track, l.active)) else { return Vec::new() };
    let Some((mut cues, el, src, ready)) =
        data::<TrackData, _>(cx, t, |x| (if active { x.active.clone() } else { x.cues.clone() }, x.el, x.src.clone(), x.ready))
    else {
        return Vec::new();
    };
    if ready != NONE
        && let Some(el) = el
        && domcore::get_attr(&cx.doc(), el, "src").unwrap_or_default() != src
    {
        let old = data::<TrackData, _>(cx, t, |x| x.loaded.clone()).unwrap_or_default();
        cues.retain(|c| !old.contains(c));
    }
    cues
}

/// El objeto de la pista `t`, que cuelga de su `<track>` o de la lista de su elemento de medios.
fn track_value(cx: &Cx, rt: &mut Runtime, t: u64) -> HostResult {
    match data::<TrackData, _>(cx, t, |x| (x.el, x.media)) {
        Some((Some(el), _)) => element_track(cx, rt, el),
        Some((None, Some(media))) => {
            let list = text_tracks(cx, rt, media)?;
            cx.slot_get(rt, list, &format!("t{t}"))
        }
        _ => Ok(Value::NULL),
    }
}

/// La entrada `cue` de la lista de datos `list`.
fn listed_value(cx: &Cx, rt: &mut Runtime, list: u64, cue: u64) -> HostResult {
    let t = data::<CueListData, _>(cx, list, |l| l.track).unwrap_or(0);
    let tv = track_value(cx, rt, t)?;
    cx.slot_get(rt, tv, &format!("c{cue}"))
}

/// `HTMLTrackElement`: su pista y su estado de carga.
#[doc(hidden)] // interno de rsm-webapi
pub fn track_element(c: Cls) -> Cls {
    c.getter("track", |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        element_track(cx, rt, n)
    })
    .getter("readyState", |cx, rt, call| {
        let n = this_element(cx, rt, call)?;
        let t = element_track(cx, rt, n)?;
        num(f64::from(track_of(cx, rt, t, |x| x.ready)?))
    })
}

/// Las dos listas son iterables: con propiedades indexadas y `length`, WebIDL les da el iterador
/// de `Array.prototype`.
pub fn install(cx: &Rc<Cx>, rt: &mut Runtime) -> Res<()> {
    rt.eval_internal(
        "(() => { const v = Array.prototype.values; for (const C of [TextTrackList, TextTrackCueList]) Object.defineProperty(C.prototype, Symbol.iterator, { value: v, writable: true, configurable: true }); })()",
        "rsm:pistas",
    )
    .map_err(|e| cx.jerr(e))?;
    Ok(())
}

pub(crate) fn register(cx: &Rc<Cx>, rt: &mut Runtime, reg: &mut Reg) -> Res<()> {
    let tracks = Cls::new(cx, "TextTrackList")
        .parent(reg.get("EventTarget"))
        .getter("length", |cx, rt, call| {
            let d = this::<ListData>(cx, rt, call.this)?;
            num(list_items(cx, rt, d)?.len() as f64)
        })
        .method("getTrackById", 1, |cx, rt, call| {
            let d = this::<ListData>(cx, rt, call.this)?;
            need(cx, rt, call, 1, "getTrackById")?;
            let id = arg_str(cx, rt, call, 0)?;
            for t in list_items(cx, rt, d)? {
                let tid = crate::bind::get(cx, rt, t, "id")?;
                if to_str(cx, rt, tid)? == id {
                    return Ok(t);
                }
            }
            Ok(Value::NULL)
        })
        .indexed(|cx, rt, d, i| Ok(list_items(cx, rt, d)?.get(i as usize).copied()), |cx, rt, d| list_items(cx, rt, d).map_or(0, |l| l.len() as u32));
    crate::events::handler_props(tracks, &["change", "addtrack", "removetrack"]).obj(rt, reg);

    let track = Cls::new(cx, "TextTrack")
        .parent(reg.get("EventTarget"))
        .getter("kind", track_text("kind"))
        .getter("label", track_text("label"))
        .getter("language", track_text("language"))
        .getter("id", track_text("id"))
        .accessor(
            "mode",
            |cx, rt, call| {
                let m = track_of(cx, rt, call.this, |t| t.mode)?;
                sv(rt, m.name())
            },
            |cx, rt, call| {
                let t = this::<TrackData>(cx, rt, call.this)?;
                let v = to_str(cx, rt, call.arg(0))?;
                // Un valor que no es de la enumeracion se ignora (atributo de Web IDL).
                let Some(mode) = Mode::ALL.iter().find(|m| m.1 == v).map(|m| m.0) else { return UNDEF };
                set_mode(cx, rt, t, mode)?;
                UNDEF
            },
        )
        .getter("cues", track_cues("cues"))
        .getter("activeCues", track_cues("activeCues"))
        .method("addCue", 1, |cx, rt, call| {
            this::<TrackData>(cx, rt, call.this)?;
            need(cx, rt, call, 1, "addCue")?;
            if this::<CueData>(cx, rt, call.arg(0)).is_err() {
                return Err(cx.type_error(rt, "Failed to execute 'addCue' on 'TextTrack': parameter 1 is not of type 'TextTrackCue'."));
            }
            add_cue(cx, rt, call.this, call.arg(0))?;
            UNDEF
        })
        .method("removeCue", 1, |cx, rt, call| {
            let t = this::<TrackData>(cx, rt, call.this)?;
            need(cx, rt, call, 1, "removeCue")?;
            let v = call.arg(0);
            let Ok(c) = this::<CueData>(cx, rt, v) else {
                return Err(cx.type_error(rt, "Failed to execute 'removeCue' on 'TextTrack': parameter 1 is not of type 'TextTrackCue'."));
            };
            if data::<CueData, _>(cx, c, |x| x.track) != Some(t) {
                return Err(dom_err(
                    cx,
                    rt,
                    "NotFoundError",
                    "Failed to execute 'removeCue' on 'TextTrack': The specified cue is not listed in the TextTrack.",
                ));
            }
            take_cue(cx, rt, call.this, v, t, c)?;
            UNDEF
        });
    crate::events::handler_props(track, &["cuechange"]).obj(rt, reg);

    Cls::new(cx, "TextTrackCueList")
        .getter("length", |cx, rt, call| {
            let d = this::<CueListData>(cx, rt, call.this)?;
            num(listed(cx, d).len() as f64)
        })
        .method("getCueById", 1, |cx, rt, call| {
            let d = this::<CueListData>(cx, rt, call.this)?;
            need(cx, rt, call, 1, "getCueById")?;
            let id = arg_str(cx, rt, call, 0)?;
            if !id.is_empty() {
                for c in listed(cx, d) {
                    if data::<CueData, _>(cx, c, |x| x.id == id) == Some(true) {
                        return listed_value(cx, rt, d, c);
                    }
                }
            }
            Ok(Value::NULL)
        })
        .indexed(
            |cx, rt, d, i| {
                let Some(c) = listed(cx, d).get(i as usize).copied() else { return Ok(None) };
                listed_value(cx, rt, d, c).map(Some)
            },
            |cx, _, d| listed(cx, d).len() as u32,
        )
        .obj(rt, reg);

    let mut cue = Cls::new(cx, "TextTrackCue")
        .parent(reg.get("EventTarget"))
        .getter("track", |cx, rt, call| {
            this::<CueData>(cx, rt, call.this)?;
            let v = cx.slot_get(rt, call.this, "track")?;
            Ok(if v.is_object() { v } else { Value::NULL })
        })
        .accessor(
            "id",
            |cx, rt, call| {
                let s = read(cx, rt, call.this, |c| c.id.clone())?;
                sv(rt, &s)
            },
            |cx, rt, call| {
                let s = to_str(cx, rt, call.arg(0))?;
                edit(cx, rt, call.this, |c| c.id = s)?;
                UNDEF
            },
        )
        .accessor(
            "startTime",
            |cx, rt, call| num(read(cx, rt, call.this, |c| c.start)?),
            |cx, rt, call| {
                let x = time(cx, rt, call.arg(0), false, "set the 'startTime' property on 'TextTrackCue'")?;
                edit(cx, rt, call.this, |c| c.start = x)?;
                UNDEF
            },
        )
        .accessor(
            "endTime",
            |cx, rt, call| num(read(cx, rt, call.this, |c| c.end)?),
            |cx, rt, call| {
                let x = time(cx, rt, call.arg(0), true, "set the 'endTime' property on 'TextTrackCue'")?;
                edit(cx, rt, call.this, |c| c.end = x)?;
                UNDEF
            },
        )
        .accessor(
            "pauseOnExit",
            |cx, rt, call| boolean(read(cx, rt, call.this, |c| c.pause_on_exit)?),
            |cx, rt, call| {
                let on = to_bool(rt, call.arg(0));
                edit(cx, rt, call.this, |c| c.pause_on_exit = on)?;
                UNDEF
            },
        );
    cue = crate::events::handler_props(cue, &["enter", "exit"]);
    let base = cue.obj(rt, reg);

    let mut vtt_cue = Cls::new(cx, "VTTCue").parent(base).ctor(|cx, rt, call| {
        need(cx, rt, call, 3, "construct 'VTTCue'")?;
        let start = time(cx, rt, call.arg(0), false, "construct 'VTTCue'")?;
        let end = time(cx, rt, call.arg(1), true, "construct 'VTTCue'")?;
        let text = to_str(cx, rt, call.arg(2))?;
        let data = CueData { id: String::new(), start, end, pause_on_exit: false, settings: vtt::Settings::default(), text, track: 0, serial: 0 };
        let c = cx.c().get("VTTCue");
        cx.new_obj_for(rt, call, c, ObjData::area_new(data))
    });
    vtt_cue = vtt_cue
        .accessor(
            "vertical",
            |cx, rt, call| {
                let v = read(cx, rt, call.this, |c| c.settings.vertical)?;
                sv(
                    rt,
                    match v {
                        vtt::Vertical::Horizontal => "",
                        vtt::Vertical::RightToLeft => "rl",
                        vtt::Vertical::LeftToRight => "lr",
                    },
                )
            },
            |cx, rt, call| {
                let s = to_str(cx, rt, call.arg(0))?;
                let v = match s.as_str() {
                    "" => Some(vtt::Vertical::Horizontal),
                    "rl" => Some(vtt::Vertical::RightToLeft),
                    "lr" => Some(vtt::Vertical::LeftToRight),
                    _ => None,
                };
                edit(cx, rt, call.this, |c| c.settings.vertical = v.unwrap_or(c.settings.vertical))?;
                UNDEF
            },
        )
        .accessor(
            "snapToLines",
            |cx, rt, call| boolean(read(cx, rt, call.this, |c| c.settings.snap_to_lines)?),
            |cx, rt, call| {
                let on = to_bool(rt, call.arg(0));
                edit(cx, rt, call.this, |c| c.settings.snap_to_lines = on)?;
                UNDEF
            },
        )
        .accessor(
            "line",
            |cx, rt, call| match read(cx, rt, call.this, |c| c.settings.line)? {
                Some(x) => num(x),
                None => sv(rt, "auto"),
            },
            |cx, rt, call| {
                let x = auto_or(cx, rt, call.arg(0), "line")?;
                edit(cx, rt, call.this, |c| c.settings.line = x)?;
                UNDEF
            },
        )
        .accessor(
            "position",
            |cx, rt, call| match read(cx, rt, call.this, |c| c.settings.position)? {
                Some(x) => num(x),
                None => sv(rt, "auto"),
            },
            |cx, rt, call| {
                let x = match auto_or(cx, rt, call.arg(0), "position")? {
                    Some(x) => Some(percent(cx, rt, x, "position")?),
                    None => None,
                };
                edit(cx, rt, call.this, |c| c.settings.position = x)?;
                UNDEF
            },
        )
        .accessor(
            "size",
            |cx, rt, call| num(read(cx, rt, call.this, |c| c.settings.size)?),
            |cx, rt, call| {
                let x = time(cx, rt, call.arg(0), false, "set the 'size' property on 'VTTCue'")?;
                let x = percent(cx, rt, x, "size")?;
                edit(cx, rt, call.this, |c| c.settings.size = x)?;
                UNDEF
            },
        )
        .accessor(
            "align",
            |cx, rt, call| {
                let a = read(cx, rt, call.this, |c| c.settings.align)?;
                sv(rt, a.name())
            },
            |cx, rt, call| {
                let s = to_str(cx, rt, call.arg(0))?;
                if let Some(a) = vtt::Align::from_name(&s) {
                    edit(cx, rt, call.this, |c| c.settings.align = a)?;
                }
                UNDEF
            },
        )
        .accessor(
            "text",
            |cx, rt, call| {
                let s = read(cx, rt, call.this, |c| c.text.clone())?;
                sv(rt, &s)
            },
            |cx, rt, call| {
                let s = to_str(cx, rt, call.arg(0))?;
                edit(cx, rt, call.this, |c| c.text = s)?;
                UNDEF
            },
        )
        .method("getCueAsHTML", 0, |cx, rt, call| {
            let s = read(cx, rt, call.this, |c| c.text.clone())?;
            fragment(cx, rt, &s)
        });
    vtt_cue.obj(rt, reg);
    Ok(())
}
