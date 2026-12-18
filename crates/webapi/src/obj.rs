//! Estado Rust de los objetos del anfitrion y datos laterales de los nodos.

use rsm_dom::{Atom, NodeId};
use std::rc::Rc;

/// Estado de un objeto del anfitrion (los valores JS que necesite van en sus
/// ranuras privadas, no aqui).
pub(crate) enum ObjData {
    DomException { name: Rc<str>, message: String },
    /// Lista estatica (querySelectorAll) o viva (childNodes, getElementsByName).
    NodeList(NodeListData),
    Collection(Box<crate::collections::CollData>),
    TokenList { el: NodeId, attr: &'static str },
    Dataset(NodeId),
    Attributes(NodeId),
    Attr(Box<AttrData>),
    Event(Box<crate::events::EventData>),
    Range(Box<crate::range::RangeData>),
    Selection,
    Walker(Box<crate::traversal::WalkerData>),
    MutationObserver(Box<crate::mutation::ObserverData>),
    MutationRecord,
    /// Objeto sin estado propio mas alla de su clase y sus ranuras.
    Plain,
    Style(Box<crate::cssom::StyleData>),
    Sheet(Box<crate::cssom::SheetData>),
    Abort(Box<crate::eventloop::AbortData>),
    Port(Box<crate::eventloop::PortData>),
    Observer(Box<crate::observers::ObsData>),
    Blob(Box<crate::data::BlobData>),
    Url(Box<crate::data::UrlData>),
    Params(Box<crate::data::ParamsData>),
    FormData(Box<crate::data::FormDataData>),
    Headers(Box<crate::net::HeadersData>),
    Request(Box<crate::net::RequestData>),
    Response(Box<crate::net::ResponseData>),
    Xhr(Box<crate::net::XhrData>),
    Ws(Box<crate::websocket::WsData>),
    Reader(Box<crate::data::ReaderData>),
    TextCodec(Box<crate::data::CodecData>),
    Storage(crate::host::StorageKind),
    /// Ventana de otro marco.
    Remote(crate::host::WindowRef),
    Mql(Box<crate::window_api::MqlData>),
    Validity(NodeId),
    Rects(Vec<crate::host::Rect>),
    Ctx2D(Box<crate::canvas::Ctx2D>),
    Path2D(Box<crate::canvas_path::Builder>),
    Gradient(std::sync::Arc<crate::canvas_api::GradientSpec>),
    Pattern(Box<crate::canvas::PatternData>),
    /// `ImageData` (ancho, alto); los bytes estan en su ranura `data`.
    ImageData(u32, u32),
    Bitmap(Box<crate::canvas::BitmapData>),
    Offscreen(Box<crate::canvas::Offscreen>),
    TimeRanges(Vec<(f64, f64)>),
    /// Codigo y mensaje de `MediaError`.
    MediaError(u8, String),
    /// `TextTrackList` de un elemento de medios y las pistas que se le anadieron por script.
    TextTracks { media: NodeId, added: Vec<u64> },
    TextTrack(Box<crate::media::TrackData>),
    MediaSource(Box<crate::mse::MsData>),
    SourceBuffer(Box<crate::mse::SbData>),
    /// `sourceBuffers` o `activeSourceBuffers` (indices como propiedades propias).
    SbList { source: u64 },
    /// Contexto WebGL y sus objetos (`webgl`).
    WebGl(Box<crate::webgl::GlCtx>),
    GlObj(crate::webgl::GlObj),
    GlLoc(crate::webgl::GlLoc),
    /// `WebGLActiveInfo`: nombre, tamano y tipo.
    GlInfo(Box<(String, i32, u32)>),
    /// `WebGLShaderPrecisionFormat`: rangeMin, rangeMax, precision.
    GlPrec([i32; 3]),
    /// Objeto de una extension: contexto.
    GlExt(u64),
    /// `CryptoKey`: su material se borra al soltarse la ultima referencia.
    CryptoKey(std::sync::Arc<rsm_crypto::Key>),
}

#[derive(Clone)]
pub(crate) enum NodeListData {
    Static(Rc<[NodeId]>),
    Children(NodeId),
    /// `getElementsByName`: raiz y nombre.
    ByName(NodeId, Rc<str>),
    /// `label.labels` y parecidos: el control.
    Labels(NodeId),
    Empty,
}

pub(crate) struct AttrData {
    /// Elemento propietario mientras el atributo este puesto.
    pub owner: Option<NodeId>,
    pub namespace: Option<Atom>,
    pub prefix: Option<Atom>,
    pub local: Atom,
    /// Valor propio cuando no tiene propietario.
    pub value: String,
}

/// Estado de los elementos que no cabe en el arbol.
#[derive(Default, Clone)]
pub(crate) struct NodeExtra {
    /// Valor actual de `input`/`textarea` (`None`: el valor por defecto).
    pub value: Option<String>,
    pub dirty_value: bool,
    pub checked: Option<bool>,
    pub dirty_checked: bool,
    pub selected: Option<bool>,
    pub dirty_selected: bool,
    pub indeterminate: bool,
    pub custom_validity: String,
    pub sel_start: u32,
    pub sel_end: u32,
    pub sel_backward: bool,
    pub script: ScriptFlags,
    pub dialog_modal: bool,
    /// Popover abierto, y el boton que lo abrio.
    pub popover_open: bool,
    pub popover_invoker: Option<NodeId>,
    /// `toggle` pendiente: numero del ultimo y estado de antes del primero.
    pub popover_toggle: (u32, Option<&'static str>),
    pub return_value: Option<String>,
    /// Espacio de nombres de elementos que no son HTML, SVG ni MathML (o sin espacio).
    pub other_ns: Option<Rc<str>>,
    /// Elemento creado con prefijo (`svg:rect`).
    pub prefix: Option<Rc<str>>,
    /// Ya se busco el elemento de autofocus o se marco como enviado.
    pub flag: u32,
}

#[derive(Default, Clone, Copy)]
pub(crate) struct ScriptFlags {
    pub already_started: bool,
    pub parser_inserted: bool,
    /// `async` implicito de los scripts insertados por el DOM.
    pub non_blocking: bool,
}

/// Documentos que no son el principal.
#[derive(Clone)]
pub(crate) struct DocInfo {
    pub html: bool,
    pub content_type: Rc<str>,
    pub url: Rc<str>,
    pub quirks: bool,
}
