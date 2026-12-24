//! Enganches del nucleo hacia las areas que pueden vivir en su propio crate: CSSOM, WebGL, lienzo 2D, IndexedDB,
//! Cache Storage, medios y MSE, y WebCrypto. El nucleo no nombra sus modulos ni sus tipos; los llama por esta
//! tabla, que la ventana rellena una sola vez (la primera que se crea; las siguientes ya la
//! encuentran puesta) y que despues no cambia. Son punteros a funciones de Rust: nada de esto es
//! accesible desde JavaScript.

use crate::bind::{Cls, Reg};
use crate::cx::{Cx, Res};
use crate::obj::ObjData;
use rsm_dom::NodeId;
use rsm_idb::tlv::{Item, Stream};
use rsm_js::Rooted;
use rsm_js::{CallInfo, HostResult, Runtime, Value};
use rsm_webapi_host::host::RequestId;
use std::cell::{Cell, RefCell};
use std::collections::{HashMap, VecDeque};
use std::rc::Rc;
use std::sync::{Arc, OnceLock};

/// Registro de clases de un area, en el punto del registro general donde estaba.
pub(crate) type Register = fn(&Rc<Cx>, &mut Runtime, &mut Reg) -> Res<()>;

/// Tabla de enganches del nucleo hacia las areas.
///
/// Contrato de los enganches que reciben un `&ObjData` (`is_media_source`, `cites_node`): se
/// llaman con `cx.s` prestado, asi que no pueden tocar `cx.s` (ni nada que lo pida prestado) ni
/// volver a entrar en JavaScript; solo miran el estado que reciben.
#[derive(Clone, Copy)]
#[doc(hidden)] // interno de rsm-webapi
pub struct Areas {
    pub media_register: Register,
    pub mse_register: Register,
    pub webgl_register: Register,
    /// Contexto 2D, `Path2D`, gradientes, patrones, `ImageData`, `ImageBitmap` y `OffscreenCanvas`.
    pub canvas_register: Register,
    /// Metodos de `HTMLCanvasElement`, `createImageBitmap` y los ayudantes JS de `ImageData`.
    pub canvas_install: fn(&Rc<Cx>, &mut Runtime) -> Res<()>,
    pub crypto_register: Register,
    /// Quita del global lo que esta ventana no puede ofrecer (tambien en un marco en blanco).
    pub hide_unsupported: fn(&Cx, &mut Runtime) -> Res<()>,
    /// `PluginArray`, `MimeTypeArray`, `Plugin` y `MimeType` (los del visor de PDF).
    pub plugins_register: Register,
    /// `FileList` (area de archivos elegidos), y lo que anade a `HTMLInputElement`.
    pub files_register: Register,
    pub files_input: fn(Cls) -> Cls,
    /// Activar un `input type=file`: pide el selector.
    pub files_choose: fn(&Cx, &mut Runtime, rsm_dom::NodeId) -> Res<()>,
    /// `WebAssembly` (area de WebAssembly).
    pub wasm_register: Register,
    /// `NavigatorUAData`, si el proceso anuncia Client Hints.
    pub uadata_register: Register,
    /// `Permissions` y `PermissionStatus` (`navigator.permissions`).
    pub permissions_register: Register,
    /// La pagina escucha en la ventana a un sensor de movimiento u orientacion.
    pub device_listen: fn(&Cx, &mut Runtime, &str) -> Res<()>,
    /// `document.createEvent` de un suceso de un aparato; `None`, no existe aqui.
    pub device_event: fn(&Cx, &mut Runtime, &str) -> Res<Option<Value>>,
    /// `navigator.credentials` y `PublicKeyCredential`, si el integrador ofrece claves de acceso.
    pub credentials_register: Register,
    /// `navigator.mediaDevices`, si el integrador ofrece camara y microfono.
    pub capture_register: Register,
    /// Lo que hace sonar un `MediaStream` en un elemento multimedia (ver `webapi-audio`).
    pub stream_play: fn(&Cx, &mut Runtime, Value) -> Res<Option<Value>>,
    /// La pista de audio de un valor que puede ser un `MediaStream`.
    pub stream_audio: fn(&Cx, &mut Runtime, Value) -> Res<rsm_webapi_host::capture::StreamAudio>,
    /// Un `MediaStream` cuyo audio sale de `feed`, con la etiqueta dada; `None` si no hay flujos.
    pub stream_from_audio: fn(&Cx, &mut Runtime, Arc<dyn rsm_webapi_host::capture::AudioFeed>, &str) -> Res<Option<Value>>,
    /// Trusted Types: sus clases y el getter `trustedTypes` de la ventana.
    pub trusted_register: Register,
    /// Lo que un sumidero hace con un valor (ver [`crate::csp::trusted_text`]).
    pub trusted_value: fn(&Cx, &mut Runtime, Value, crate::csp::TrustedUse) -> Res<Option<String>>,
    pub trusted_types: fn(&Cx, &mut Runtime, &CallInfo) -> HostResult,
    /// Lo que Chrome tiene y el nucleo no: `Notification`, `performance.memory` y lo que falta en
    /// `window.chrome` (las clases, y despues su instalacion en el realm; `true` en un worker).
    pub compat_register: Register,
    pub compat_install: fn(&Rc<Cx>, &mut Runtime, bool) -> Res<()>,
    /// La forma de WebIDL para las interfaces de `clases`, escritas en JavaScript.
    pub idl_apply: fn(&Cx, &mut Runtime, Value) -> Res<()>,
    /// `getContext('webgl' | 'webgl2')` de un `<canvas>` (con su nodo) o de un `OffscreenCanvas`.
    pub webgl_context: fn(&Cx, &mut Runtime, Option<NodeId>, Value, Value, Value, Value, bool) -> HostResult,
    /// Imagen actual de un lienzo con contexto WebGL, si lo tiene.
    pub webgl_snapshot: fn(&Cx, &mut Runtime, Value) -> Res<Option<crate::Bitmap>>,
    pub webgl_is_global: fn(&str) -> bool,
    /// `MediaSourceHandle` (area multimedia): si lo es, sacarlo para transferirlo y
    /// reconstruirlo al llegar.
    pub media_handle_is: fn(&Cx, &Runtime, Value) -> bool,
    pub media_handle_export: fn(&Cx, &mut Runtime, Value) -> Res<u64>,
    pub media_handle_import: fn(&Cx, &mut Runtime, u64) -> Res<Value>,
    /// Un elemento multimedia recibio otro `src`: su `MediaSource` se suelta.
    pub media_unload: fn(&Cx, &mut Runtime, rsm_dom::NodeId),
    /// Un `MediaSourceHandle` recogido sin usar: su numero.
    pub media_handle_dropped: fn(&crate::obj::ObjData) -> Option<u64>,
    /// Lo que el `MediaSource` de un worker manda, y aviso de que ese worker ya no esta.
    pub media_up: fn(&Cx, u32, crate::worker::MediaUp),
    pub media_gone: fn(&Cx, u32),
    /// Un marco dentro de un documento en blanco (`None`: los que se acaban de escribir) da su `load`.
    pub inner_frame: fn(&Cx, &mut Runtime, Option<rsm_dom::NodeId>) -> Res<()>,
    /// APIs que se instalan la primera vez que se tocan (IndexedDB, `BroadcastChannel`, Web
    /// Locks): sus nombres globales (que tambien existen en los workers) y la instalacion.
    pub lazy_is_global: fn(&str) -> bool,
    pub lazy_install: fn(&Rc<Cx>, &mut Runtime) -> Res<()>,
    /// `caches` y las interfaces de Cache Storage (solo en contexto seguro).
    pub cache_install: fn(&Rc<Cx>, &mut Runtime) -> Res<()>,
    /// Llamadas de Cache Storage del worker `ctx`, que la ventana reenvia; y su final.
    pub cache_relay: fn(&Cx, u32, Vec<u8>),
    pub cache_relay_gone: fn(&Cx, u32),
    /// `navigator.serviceWorker` en la ventana (si el integrador lo ofrece).
    pub service_install: fn(&Rc<Cx>, &mut Runtime) -> Res<()>,
    /// El hilo de un service worker: su global y el mensaje `START` del navegador.
    pub service_scope: fn(&Rc<Cx>, &mut Runtime, &[u8]) -> Res<()>,
    /// Corriente de los service workers para este contexto.
    pub service_receive: fn(&Cx, &mut Runtime, &[u8]) -> Res<()>,
    /// El hilo de un service worker ya ejecuto su script principal (bien o mal).
    pub service_evaluated: fn(&Cx, &mut Runtime, bool),
    /// El hilo `ctx` de un service worker termino por su cuenta.
    pub service_exited: fn(&Cx, u32),
    pub media_element: fn(Cls) -> Cls,
    pub media_video: fn(Cls) -> Cls,
    /// Los miembros de Picture in Picture de `Document` y de `ShadowRoot`.
    pub media_document: fn(Cls) -> Cls,
    pub media_shadow_root: fn(Cls) -> Cls,
    pub media_track_element: fn(Cls) -> Cls,
    /// Un script metio un `<track>` en `parent` o lo saco de el.
    pub media_track_moved: fn(&Cx, &mut Runtime, NodeId, NodeId) -> Res<()>,
    /// `navigator.mediaSession`.
    pub media_session: fn(&Cx, &mut Runtime, Value) -> HostResult,
    pub media_audio_ctor: fn(&Cx, &mut Runtime, &CallInfo) -> HostResult,
    /// El estado es el de un `MediaSource`.
    pub is_media_source: fn(&ObjData) -> bool,
    /// El estado de area cita el nodo (para `transplant`).
    pub cites_node: fn(&ObjData, &dyn Fn(&NodeId) -> bool) -> bool,
    /// Si el objeto de area va con su elemento (su `style`), el mismo sobre otro nodo y su
    /// interfaz (para `transplant`).
    pub moved_to: fn(&ObjData, NodeId) -> Option<(ObjData, &'static str)>,
    /// Cuerpo del hilo de un worker dedicado (crea su ventana; lo pone la fachada).
    pub worker_main: fn(crate::worker::Init),
    /// Clave de un `CryptoKey` de este realm.
    pub crypto_key_of: fn(&Cx, &Runtime, Value) -> Option<Arc<rsm_crypto::Key>>,
    /// `CryptoKey` de este realm para una clave.
    pub crypto_wrap_key: fn(&Cx, &mut Runtime, Arc<rsm_crypto::Key>) -> Res<Value>,
    /// Linea de tiempo de rendimiento: `performance` y sus entradas; `PerformanceObserver` y las
    /// entradas de navegacion (cada uno en su punto del registro); sus ayudantes en la ventana.
    pub perf_register: Register,
    pub perf_register_observers: Register,
    pub perf_install: fn(&Rc<Cx>, &mut Runtime) -> Res<()>,
    /// `ReadableStream`, `WritableStream`, `TransformStream` y los suyos, en ventanas y workers.
    pub streams_install: fn(&Rc<Cx>, &mut Runtime) -> Res<()>,
    /// `navigation` y sus interfaces (Navigation API), que se cargan al primer uso.
    pub navigation_install: fn(&Rc<Cx>, &mut Runtime) -> Res<()>,
    /// `history`, en su punto del registro.
    pub navigation_register: Register,
    /// Navegacion de la pagina en su propia ventana (URL, reemplaza, el enlace): falso si ya esta
    /// hecha (fragmento, interceptada) o cancelada y no hay nada que pedir al navegador.
    pub navigation_to: fn(&Cx, &mut Runtime, &rsm_url::Url, bool, Option<rsm_dom::NodeId>) -> Res<bool>,
    /// Navegar a una URL `javascript:` (la URL, el destino, quien lo pide si es otra ventana): la
    /// ejecuta esa ventana, si es del agente.
    pub javascript_navigation: fn(&Cx, &mut Runtime, &str, &str, Option<&Cx>) -> Res<()>,
    /// `navigation_to` para el envio de un formulario (con sus pares si es `POST`).
    pub navigation_form: fn(&Cx, &mut Runtime, rsm_url::Url, rsm_dom::NodeId, Option<&[(String, String)]>) -> Res<bool>,
    /// `location.reload()` e `history.go(0)`.
    pub navigation_reload: fn(&Cx, &mut Runtime) -> Res<()>,
    /// `window.stop()`.
    pub window_stop: fn(&Cx, &mut Runtime) -> Res<()>,
    /// Empieza una peticion que tendra su entrada de Resource Timing (URL y `initiatorType`).
    pub perf_request: fn(&Cx, &mut Runtime, crate::host::RequestId, &str, &'static str) -> Res<()>,
    /// `securitypolicyviolation`: directiva, lo negado, la politica, la muestra y si es de solo aviso.
    pub csp_violation: fn(&Cx, &mut Runtime, &crate::csp::Violation) -> Res<()>,
    /// CSSOM: sus clases (`CSS`, estilos, hojas, reglas) y lo que se ajusta tras registrarlas.
    pub cssom_register: Register,
    pub cssom_install: fn(&mut Runtime) -> Result<(), rsm_js::JsError>,
    /// `element.style`, y `sheet` de `<style>` y `<link>`.
    pub style_mixin: fn(Cls) -> Cls,
    pub sheet_owner_mixin: fn(Cls) -> Cls,
    /// `document.styleSheets` y `getComputedStyle`.
    pub style_sheets: fn(&Cx, &mut Runtime, &CallInfo) -> HostResult,
    pub computed_style: fn(&Cx, &mut Runtime, &CallInfo) -> HostResult,
    /// El id de una `CSSStyleSheet`; y, si el estado es el de una construida, el suyo.
    pub sheet_id: fn(&Cx, &Runtime, Value) -> Option<u64>,
    pub constructed_sheet: fn(&ObjData) -> Option<u64>,
    /// `document.fonts` y `FontFace` en la ventana.
    pub fonts_install: fn(&Rc<Cx>, &mut Runtime) -> Res<()>,
    /// Web Audio (`AudioContext` y los suyos), solo en ventanas.
    pub audio_install: fn(&Rc<Cx>, &mut Runtime) -> Res<()>,
    /// DOM de SVG: los miembros de `SVGGraphicsElement`, `SVGGeometryElement` y
    /// `SVGTextContentElement`, y los valores animables de cada elemento.
    pub svg_graphics: fn(Cls) -> Cls,
    pub svg_geometry: fn(Cls) -> Cls,
    pub svg_text_content: fn(Cls) -> Cls,
    pub svg_install: fn(&Rc<Cx>, &mut Runtime) -> Res<()>,
    /// Otras ventanas: lo que hace falta en cada realm para crear sus objetos.
    pub frames_register: fn(&Rc<Cx>, &mut Runtime) -> Res<()>,
    /// `document.open()` en el documento de la ventana: `true` si ahora se puede escribir en el.
    pub document_open: fn(&Cx, &mut Runtime) -> Res<bool>,
    pub document_close: fn(&Cx, &mut Runtime) -> Res<()>,
    /// Lo que inserto el parser de un documento abierto por script.
    pub written_nodes: fn(&Cx, Vec<rsm_html::Notification>),
    /// `contentWindow` y `contentDocument` de un marco.
    pub content_window: fn(&Cx, &mut Runtime, NodeId) -> HostResult,
    pub content_document: fn(&Cx, &mut Runtime, NodeId) -> Res<Value>,
    /// El valor es el objeto de otra ventana o su `location`.
    pub is_window_proxy: fn(&Cx, &mut Runtime, Value) -> bool,
    /// `window.top`, `parent`, `opener`, `closed`, `close()` y `open()`.
    pub window_top: fn(&Cx, &mut Runtime) -> HostResult,
    pub window_parent: fn(&Cx, &mut Runtime) -> HostResult,
    pub window_opener: fn(&Cx, &mut Runtime) -> HostResult,
    pub set_window_opener: fn(&Cx, &mut Runtime, &CallInfo) -> HostResult,
    pub window_closing: fn(&Cx) -> bool,
    /// Con la pagina de la ventana y quien la cierra, si es otro documento del agente.
    pub window_close: fn(&Cx, Option<(u32, Rc<Cx>)>),
    pub window_open: fn(&Cx, &mut Runtime, &CallInfo) -> HostResult,
    /// Pantalla completa: los metodos de `Element`, `HTMLVideoElement` y `Document`, lo que sale
    /// del documento, los eventos pendientes y `ShadowRoot.fullscreenElement`.
    pub fullscreen_element: fn(Cls) -> Cls,
    pub fullscreen_video: fn(Cls) -> Cls,
    pub fullscreen_document: fn(Cls) -> Cls,
    pub fullscreen_after_remove: fn(&Cx),
    pub fullscreen_run_events: fn(&Cx, &mut Runtime) -> Res<()>,
    pub fullscreen_shadow_element: fn(&Cx, &mut Runtime, NodeId) -> HostResult,
    /// DOM suelto. Recorrido del arbol: sus clases, los metodos de `document` y el ajuste de los
    /// iteradores al quitar un nodo.
    pub traversal_register: Register,
    pub create_tree_walker: fn(&Cx, &mut Runtime, &CallInfo) -> HostResult,
    pub create_node_iterator: fn(&Cx, &mut Runtime, &CallInfo) -> HostResult,
    pub traversal_on_remove: fn(&Cx, &mut Runtime, NodeId) -> Res<()>,
    /// Marcado: `DOMParser` y `XMLSerializer`, los getters `innerHTML` y `outerHTML` y el fragmento XML.
    pub markup_register: Register,
    pub serialize_children: fn(&Cx, NodeId) -> String,
    pub serialize_outer: fn(&Cx, NodeId) -> String,
    pub parse_xml_fragment: fn(&Cx, &mut Runtime, NodeId, &str) -> Res<NodeId>,
    /// El reflejo de ARIA y la captura del puntero en `Element`; el reflejo, en `ElementInternals`.
    pub dom_element: fn(Cls) -> Cls,
    pub aria_internals: fn(Cls) -> Cls,
    /// Clases del DOM suelto que van tras las de eventos (`TouchEvent`, XPath...), y los miembros
    /// que anade a otra clase (las de eventos, `Document`...).
    pub dom_register: Register,
    pub dom_members: fn(&str, Cls) -> Cls,
    /// `ResizeObserver` e `IntersectionObserver`.
    pub observers_register: Register,
    /// `DataTransfer` (solo en ventanas).
    pub datatransfer_install: fn(&Rc<Cx>, &mut Runtime) -> Res<()>,
    pub websocket_register: Register,
    /// Red (`rsm-webapi-net`): `fetch`, `Request`, `Response`, `Headers` y `XMLHttpRequest`, sus
    /// clases y lo que se instala en el global, y `navigator.sendBeacon`.
    pub net_register: Register,
    pub net_install: fn(&Rc<Cx>, &mut Runtime) -> Res<()>,
    pub send_beacon: fn(&Cx, &mut Runtime, &CallInfo) -> HostResult,
    /// Cache Storage lee y pide como `fetch`, con la respuesta en una caja.
    pub net_read_boxed: fn(&Cx, &mut Runtime, Value) -> HostResult,
    pub net_fetch_boxed: fn(&Cx, &mut Runtime, &CallInfo) -> HostResult,
    /// `EventSource`, despues de `fetch`.
    pub eventsource_install: fn(&Rc<Cx>, &mut Runtime) -> Res<()>,
    /// Web Animations, y la entrega de los globales de la ventana ya todos puestos.
    pub animation_register: Register,
    pub animation_bind_globals: fn(&Cx, &mut Runtime) -> Res<()>,
}

static AREAS: OnceLock<Areas> = OnceLock::new();

/// Pone la tabla si aun no esta puesta; si ya lo esta, no cambia nada.
#[doc(hidden)] // interno de rsm-webapi
pub fn install(a: Areas) {
    poner_una_vez(&AREAS, a);
}

/// La primera tabla que llega se queda; las siguientes se descartan.
fn poner_una_vez(celda: &OnceLock<Areas>, a: Areas) {
    let _ = celda.set(a);
}

/// La tabla. Antes de crear la primera ventana no hay areas: se comportan como si faltaran.
#[doc(hidden)] // interno de rsm-webapi
pub fn areas() -> &'static Areas {
    AREAS.get().unwrap_or(&SIN_AREAS)
}

static SIN_AREAS: Areas = Areas {
    media_register: |_, _, _| Ok(()),
    mse_register: |_, _, _| Ok(()),
    webgl_register: |_, _, _| Ok(()),
    canvas_register: |_, _, _| Ok(()),
    canvas_install: |_, _| Ok(()),
    crypto_register: |_, _, _| Ok(()),
    hide_unsupported: |_, _| Ok(()),
    plugins_register: |_, _, _| Ok(()),
    files_register: |_, _, _| Ok(()),
    files_input: |c| c,
    files_choose: |_, _, _| Ok(()),
    wasm_register: |_, _, _| Ok(()),
    uadata_register: |_, _, _| Ok(()),
    permissions_register: |_, _, _| Ok(()),
    device_listen: |_, _, _| Ok(()),
    device_event: |_, _, _| Ok(None),
    credentials_register: |_, _, _| Ok(()),
    capture_register: |_, _, _| Ok(()),
    stream_play: |_, _, _| Ok(None),
    stream_audio: |_, _, _| Ok(rsm_webapi_host::capture::StreamAudio::NotAStream),
    stream_from_audio: |_, _, _, _| Ok(None),
    trusted_register: |_, _, _| Ok(()),
    trusted_value: |_, _, _, _| Ok(None),
    trusted_types: |_, _, _| Ok(Value::UNDEFINED),
    compat_register: |_, _, _| Ok(()),
    compat_install: |_, _, _| Ok(()),
    idl_apply: |_, _, _| Ok(()),
    webgl_context: |_, _, _, _, _, _, _, _| Ok(Value::NULL),
    webgl_snapshot: |_, _, _| Ok(None),
    media_handle_is: |_, _, _| false,
    media_handle_export: |_, _, _| Ok(0),
    media_handle_import: |_, _, _| Ok(Value::NULL),
    media_handle_dropped: |_| None,
    media_unload: |_, _, _| {},
    media_up: |_, _, _| {},
    media_gone: |_, _| {},
    webgl_is_global: |_| false,
    inner_frame: |_, _, _| Ok(()),
    lazy_is_global: |_| false,
    lazy_install: |_, _| Ok(()),
    cache_install: |_, _| Ok(()),
    cache_relay: |_, _, _| {},
    cache_relay_gone: |_, _| {},
    service_install: |_, _| Ok(()),
    service_scope: |_, _, _| Ok(()),
    service_receive: |_, _, _| Ok(()),
    service_evaluated: |_, _, _| {},
    service_exited: |_, _| {},
    media_element: |c| c,
    media_video: |c| c,
    media_document: |c| c,
    media_shadow_root: |c| c,
    media_track_element: |c| c,
    media_track_moved: |_, _, _, _| Ok(()),
    media_session: |_, _, _| Ok(Value::UNDEFINED),
    media_audio_ctor: |cx, rt, _| Err(cx.type_error(rt, "Illegal constructor")),
    is_media_source: |_| false,
    cites_node: |_, _| false,
    moved_to: |_, _| None,
    worker_main: |_| {},
    crypto_key_of: |_, _, _| None,
    crypto_wrap_key: |cx, rt, _| Err(cx.type_error(rt, "Illegal invocation")),
    perf_register: |_, _, _| Ok(()),
    perf_register_observers: |_, _, _| Ok(()),
    perf_install: |_, _| Ok(()),
    streams_install: |_, _| Ok(()),
    navigation_install: |_, _| Ok(()),
    navigation_register: |_, _, _| Ok(()),
    navigation_to: |_, _, _, _, _| Ok(true),
    javascript_navigation: |_, _, _, _, _| Ok(()),
    navigation_form: |_, _, _, _, _| Ok(true),
    window_stop: |_, _| Ok(()),
    navigation_reload: |cx, _| {
        cx.host().reload();
        Ok(())
    },
    perf_request: |_, _, _, _, _| Ok(()),
    csp_violation: |_, _, _| Ok(()),
    fonts_install: |_, _| Ok(()),
    audio_install: |_, _| Ok(()),
    svg_graphics: |c| c,
    svg_geometry: |c| c,
    svg_text_content: |c| c,
    svg_install: |_, _| Ok(()),
    frames_register: |_, _| Ok(()),
    document_open: |_, _| Ok(false),
    document_close: |_, _| Ok(()),
    written_nodes: |_, _| (),
    content_window: |_, _, _| Ok(Value::NULL),
    content_document: |_, _, _| Ok(Value::NULL),
    is_window_proxy: |_, _, _| false,
    window_top: |_, rt| Ok(rt.global_object()),
    window_parent: |_, rt| Ok(rt.global_object()),
    window_opener: |_, _| Ok(Value::NULL),
    set_window_opener: |_, _, _| Ok(Value::UNDEFINED),
    window_closing: |_| false,
    window_close: |_, _| {},
    window_open: |_, _, _| Ok(Value::NULL),
    fullscreen_element: |c| c,
    fullscreen_video: |c| c,
    fullscreen_document: |c| c,
    fullscreen_after_remove: |_| {},
    fullscreen_run_events: |_, _| Ok(()),
    fullscreen_shadow_element: |_, _, _| Ok(Value::NULL),
    traversal_register: |_, _, _| Ok(()),
    create_tree_walker: |cx, rt, _| Err(cx.type_error(rt, "Illegal invocation")),
    create_node_iterator: |cx, rt, _| Err(cx.type_error(rt, "Illegal invocation")),
    traversal_on_remove: |_, _, _| Ok(()),
    markup_register: |_, _, _| Ok(()),
    serialize_children: |_, _| String::new(),
    serialize_outer: |_, _| String::new(),
    parse_xml_fragment: |cx, rt, _, _| Err(cx.type_error(rt, "Illegal invocation")),
    dom_element: |c| c,
    aria_internals: |c| c,
    dom_register: |_, _, _| Ok(()),
    dom_members: |_, c| c,
    observers_register: |_, _, _| Ok(()),
    datatransfer_install: |_, _| Ok(()),
    websocket_register: |_, _, _| Ok(()),
    eventsource_install: |_, _| Ok(()),
    net_register: |_, _, _| Ok(()),
    net_install: |_, _| Ok(()),
    send_beacon: |_, _, _| Ok(Value::UNDEFINED),
    net_read_boxed: |_, _, _| Ok(Value::UNDEFINED),
    net_fetch_boxed: |_, _, _| Ok(Value::UNDEFINED),
    animation_register: |_, _, _| Ok(()),
    animation_bind_globals: |_, _| Ok(()),
    cssom_register: |_, _, _| Ok(()),
    cssom_install: |_| Ok(()),
    style_mixin: |c| c,
    sheet_owner_mixin: |c| c,
    style_sheets: |_, _, _| Ok(Value::NULL),
    computed_style: |_, _, _| Ok(Value::NULL),
    sheet_id: |_, _, _| None,
    constructed_sheet: |_| None,
};

// ---- estado de las areas que guarda el nucleo ----

/// Sujeta el envoltorio de un elemento de medios, y con el su nodo, su arbol si esta suelto y sus
/// oyentes. Se suelta cuando el motor dice que ya no tiene nada en marcha.
#[doc(hidden)] // interno de rsm-webapi
pub fn hold_media(cx: &Cx, rt: &mut Runtime, n: NodeId) -> Res<()> {
    // El documento en blanco de un marco no lo repasa el motor: sujetarlo seria para siempre.
    if !crate::blank::is_blank_frame(cx) && !cx.page.borrow().media.held.contains_key(&n) {
        let w = cx.wrap(rt, n)?;
        let root = rt.root(w);
        cx.page.borrow_mut().media.held.insert(n, root);
    }
    Ok(())
}

/// Promesas de `play()` sin resolver y elementos con algo en marcha (los usa `media`).
#[derive(Default)]
pub struct Pending {
    pub promises: HashMap<u32, Rooted>,
    pub next: u32,
    /// Elementos con algo en marcha (sonando, cargando, en la ventana flotante...): no se recogen
    /// aunque ningun script los recuerde (ver [`hold_media`]).
    pub held: HashMap<NodeId, Rooted>,
    /// Eventos de elementos en cola, aun sin entregar a los scripts.
    pub undelivered: u32,
    /// Entradas de subtitulos metidas en alguna pista (para su orden).
    pub cue_serial: u64,
    /// Posicion de cada elemento en el ultimo repaso de sus pistas de texto.
    pub last_time: HashMap<NodeId, f64>,
    /// Archivos de `<track>` en camino.
    pub track_fetches: HashMap<RequestId, TrackFetch>,
    pub session: Session,
    /// `requestVideoFrameCallback` pendientes: elemento, numero y funcion.
    pub video_callbacks: Vec<(NodeId, u32, Rooted)>,
    /// El video de este documento que esta en la ventana flotante.
    pub pip: Option<PictureInPicture>,
    /// Las ventanas pedidas y sin contestar (el video y la promesa de `requestPictureInPicture`;
    /// sin ella, el menu contextual) y `exitPictureInPicture`.
    pub pip_asked: Vec<(NodeId, Option<Rooted>)>,
    pub pip_exits: Vec<Rooted>,
}

/// Un video en la ventana flotante.
pub struct PictureInPicture {
    pub node: NodeId,
    /// Su `PictureInPictureWindow`, con su numero y su tamano.
    pub window: Rooted,
    pub serial: u32,
    pub size: (u32, u32),
}

/// El archivo WebVTT de un `<track>` mientras llega.
pub struct TrackFetch {
    /// Su `TextTrack`.
    pub track: Rooted,
    pub bytes: Vec<u8>,
    pub status: u16,
}

/// Lo de `navigator.mediaSession`.
#[derive(Default)]
pub struct Session {
    /// Accion y funcion que la atiende.
    pub handlers: Vec<(&'static str, Rooted)>,
    /// `playbackState`; vacio, `none`.
    pub playback: &'static str,
}

/// Estado de IndexedDB de un contexto (lo usa `idb`).
#[derive(Default)]
pub struct IdbState {
    /// Corriente de salida pendiente de entregar al integrador.
    pub out: RefCell<Vec<u8>>,
    pub stream: RefCell<Stream>,
    pub inbox: RefCell<VecDeque<Item>>,
    /// Hay una tarea encolada que atiende `inbox` y los pasos del JavaScript.
    pub queued: Cell<bool>,
    /// El JavaScript pidio despertar (tiene pasos pendientes).
    pub woken: Cell<bool>,
    /// Hay transacciones que desactivar al final de la tarea.
    pub cleanup: Cell<bool>,
    pub installed: Cell<bool>,
    /// Tiene conexiones abiertas o peticiones en curso (al final de la ultima tarea).
    pub busy: Cell<bool>,
    /// En esta tarea el JavaScript de IndexedDB mando algo, pidio despertar o recibio respuestas:
    /// solo entonces puede cambiar `busy` (mirarlo tras cada tarea costaba una llamada a JS).
    pub activity: Cell<bool>,
    /// La corriente de entrada se rompio: el navegador no habla bien; se deja de escuchar.
    pub broken: Cell<bool>,
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn la_tabla_solo_se_pone_una_vez() {
        fn otra(_: &str) -> bool {
            true
        }
        // Una celda propia: la global del proceso no se toca (otras pruebas crean ventanas).
        let celda = OnceLock::new();
        poner_una_vez(&celda, Areas { webgl_is_global: |_| false, ..SIN_AREAS });
        let primera = celda.get().map(|a| a.webgl_is_global as usize);
        poner_una_vez(&celda, Areas { webgl_is_global: otra, ..SIN_AREAS });
        assert_eq!(celda.get().map(|a| a.webgl_is_global as usize), primera, "una segunda tabla no sustituye a la primera");
        assert_ne!(primera, Some(otra as fn(&str) -> bool as usize));
    }
}
