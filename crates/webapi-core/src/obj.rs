//! Estado Rust de los objetos del anfitrion y datos laterales de los nodos.

use rsm_dom::{Atom, NodeId};
use std::any::Any;
use std::rc::Rc;

/// Estado de un objeto del anfitrion (los valores JS que necesite van en sus
/// ranuras privadas, no aqui).
#[doc(hidden)] // interno de rsm-webapi
pub enum ObjData {
    DomException {
        name: Rc<str>,
        message: String,
        /// `quota` y `requested` de un `QuotaExceededError`; `None` en los demas `DOMException`.
        quota: Option<Box<[Option<f64>; 2]>>,
    },
    /// Lista estatica (querySelectorAll) o viva (childNodes, getElementsByName).
    NodeList(NodeListData),
    Collection(Box<crate::collections::CollData>),
    TokenList {
        el: NodeId,
        attr: &'static str,
    },
    Dataset(NodeId),
    Attributes(NodeId),
    Attr(Box<AttrData>),
    Event(Box<crate::events::EventData>),
    Range(Box<crate::range::RangeData>),
    Selection,
    MutationObserver(Box<crate::mutation::ObserverData>),
    MutationRecord(Box<crate::mutation::RecData>),
    /// Objeto sin estado propio mas alla de su clase y sus ranuras.
    Plain,
    Abort(Box<crate::eventloop::AbortData>),
    Port(Box<crate::eventloop::PortData>),
    Observer(Box<crate::observers::ObsData>),
    Blob(Box<crate::data::BlobData>),
    /// Los datos de un `FileList`; sus objetos `File` van en las ranuras `0`, `1`...
    FileList(Rc<[crate::data::BlobData]>),
    Url(Box<crate::data::UrlData>),
    Origin(Box<rsm_url::Origin>),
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
    Mql(Box<crate::window_api::MqlData>),
    Validity(NodeId),
    Rects(Vec<crate::host::Rect>),
    Path2D(Box<crate::canvas_path::Builder>),
    Gradient(std::sync::Arc<crate::canvas_api::GradientSpec>),
    /// `ImageData` (ancho, alto); los bytes estan en su ranura `data`.
    ImageData(u32, u32),
    Bitmap(Box<crate::canvas::BitmapData>),
    Offscreen(Box<crate::canvas::Offscreen>),
    /// Estado de un area que se puede separar del nucleo (CSSOM, WebGL, medios y MSE, WebCrypto): el
    /// nucleo no conoce su tipo. Se lee con [`ObjData::area`], que solo lo devuelve si es
    /// exactamente del tipo pedido; cada area usa tipos propios, asi que un objeto de un area
    /// nunca pasa por otro.
    Area(Box<dyn Any>),
}

impl ObjData {
    /// Estado de un area (ver [`ObjData::Area`]).
    #[doc(hidden)] // interno de rsm-webapi
    pub fn area_new<T: Any>(v: T) -> ObjData {
        ObjData::Area(Box::new(v))
    }

    /// El estado de area si este objeto lo tiene y es exactamente de tipo `T`.
    #[doc(hidden)] // interno de rsm-webapi
    pub fn area<T: Any>(&self) -> Option<&T> {
        match self {
            ObjData::Area(b) => b.downcast_ref::<T>(),
            _ => None,
        }
    }

    /// Como [`ObjData::area`], para modificarlo.
    #[doc(hidden)] // interno de rsm-webapi
    pub fn area_mut<T: Any>(&mut self) -> Option<&mut T> {
        match self {
            ObjData::Area(b) => b.downcast_mut::<T>(),
            _ => None,
        }
    }
}

#[derive(Clone)]
#[doc(hidden)] // interno de rsm-webapi
pub enum NodeListData {
    Static(Rc<[NodeId]>),
    Empty,
}

#[doc(hidden)] // interno de rsm-webapi
pub struct AttrData {
    /// Elemento propietario mientras el atributo este puesto.
    pub owner: Option<NodeId>,
    pub namespace: Option<Atom>,
    pub prefix: Option<Atom>,
    pub local: Atom,
    /// Valor propio cuando no tiene propietario.
    pub value: String,
}

/// Los archivos que tiene puestos un `input type=file`.
#[doc(hidden)] // interno de rsm-webapi
pub struct Picked {
    pub files: Rc<[crate::data::BlobData]>,
    /// El `FileList` que da `input.files`.
    pub list: rsm_js::Rooted,
}

/// Estado de los elementos que no cabe en el arbol.
#[derive(Default, Clone)]
#[doc(hidden)] // interno de rsm-webapi
pub struct NodeExtra {
    pub picked: Option<Rc<Picked>>,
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
    /// La seleccion del campo se fijo alguna vez.
    pub sel_set: bool,
    /// La cambio un script y el integrador aun no la ha leido.
    pub sel_script: bool,
    pub script: ScriptFlags,
    /// El [[ScriptText]] de Trusted Types: el ultimo texto de confianza de un `<script>`.
    pub script_text: Option<Rc<str>>,
    pub dialog_modal: bool,
    /// Popover abierto, y el boton que lo abrio.
    pub popover_open: bool,
    pub popover_invoker: Option<NodeId>,
    /// Numero de su ultima entrada en la capa superior (`showModal`, popover), creciente.
    pub layer_entry: u32,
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
#[doc(hidden)] // interno de rsm-webapi
pub struct ScriptFlags {
    pub already_started: bool,
    pub parser_inserted: bool,
    /// `async` implicito de los scripts insertados por el DOM.
    pub non_blocking: bool,
}

/// Documentos que no son el principal.
#[derive(Clone)]
#[doc(hidden)] // interno de rsm-webapi
pub struct DocInfo {
    pub html: bool,
    pub content_type: Rc<str>,
    pub url: Rc<str>,
    pub quirks: bool,
}
