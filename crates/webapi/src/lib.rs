//! API web para scripts: DOM, eventos, temporizadores, fetch y almacenamiento.
//!
//! [`Window`] es el contexto de una pagina: un `Runtime` de `rsm-js`, el
//! `Document` de `rsm-dom` (compartido con el parser de `rsm-html` mientras
//! se analiza) y los objetos del DOM para los scripts. Todo lo que depende del
//! resto del navegador (layout, estilos computados, red, historial,
//! almacenamiento, dialogos, reloj, foco) se pide al integrador a traves del
//! trait [`Host`].
//!
//! El integrador puede dejar el arbol dentro de la ventana y leerlo con
//! [`Window::document`], o quedarselo y prestarlo en cada llamada con
//! [`Window::swap_tree`] (asi lo hace `rsm-engine`). El valor y la marca de los
//! controles de formulario segun los scripts se leen con [`Window::control_state`].
//!
//! Solo usa `std`, no contiene `unsafe` y trata los scripts como hostiles:
//! limites de nodos, profundidad, oyentes, temporizadores y tareas, y un
//! presupuesto de tiempo por tarea.
//!
//! # No soportado
//!
//! Estas API faltan de verdad (`'x' in window` es falso): `WebSocket`,
//! `EventSource`, `SharedWorker`, Cache API, service workers,
//! `FontFace`, geolocalizacion,
//! dispositivos, notificaciones, WebRTC, WebGL (`getContext('webgl')` devuelve null;
//! el contexto 2D esta en el modulo `canvas`), Media Source Extensions, pistas de texto,
//! Web Animations, `FileList`, fullscreen, popover, `moveBefore`,
//! `CDATASection` creado por script y streams de bytes o de escritura.
//!
//! IndexedDB: ver el modulo `idb` (API en JavaScript, datos en el proceso navegador).
//!
//! Workers dedicados: ver el modulo `worker` (un `Runtime` por hilo, red a traves de la
//! pagina, mensajes serializados entre hilos).
//!
//! Shadow DOM y custom elements: el arbol de sombra, los slots y el arbol
//! aplanado estan en `rsm-dom`; aqui las API, los eventos y las reacciones. Los
//! elementos que crea el parser se mejoran al empezar la siguiente tarea, no al
//! crearse; no hay registros con ambito ni elementos asociados a formularios.
//!
//! Limitaciones: cada documento cargado en un marco tiene su propia ventana y las demas se
//! ven como las de otro origen (ver `rsm-webapi-frames`); solo el documento inicial en blanco de un
//! marco se ve de verdad, con su DOM y sus globales (ver `rsm-webapi-frames`);
//! XHR sincrono lanza `InvalidAccessError`; `document.write` solo funciona
//! durante el analisis; una URL `javascript:` no corre en una ventana nueva; `innerText` es una
//! aproximacion sin layout; las cadenas del DOM son UTF-8, asi que los
//! surrogates sueltos en nodos de texto se sustituyen por U+FFFD;
//! `StyleSheetList` y `CSSRuleList` son fotos del momento, no listas vivas;
//! profundidad maxima de insercion por script [`limits::MAX_DEPTH`].
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]
#![allow(clippy::type_complexity, clippy::too_many_arguments)]

// Modulos de los crates de debajo con sus rutas de siempre (`crate::cx`...): la fachada
// reexporta su interfaz publica tal como era antes de la division.
use rsm_webapi_core::{
    areas, bind, blank, canvas, csp, custom, cx, data, document, eventloop, events, extras, focus, forms, frames, global, input, message, modules, obj,
    pointerlock, range, scripts, state, window_api, worker,
};
use rsm_webapi_crypto::subtle;
use rsm_webapi_host::{canvas_api, canvas_path, gl_backend, host};
use rsm_webapi_idb::idb;
use rsm_webapi_media::{media, mse};
use rsm_webapi_wasm::wasm;
use rsm_webapi_webgl::webgl;

pub use rsm_webapi_core::limits;
pub use rsm_webapi_core::window_api::clamp_time;
mod clipboard;
mod compat;
mod editing;
mod eval_csp;
mod idl;
mod originals;
mod permissions;
mod plugins;
pub use rsm_webapi_host::capture;
pub use rsm_webapi_host::credentials;
pub use rsm_webapi_host::csp::DENY_ALL as CSP_DENY_ALL;
pub use rsm_webapi_host::devices;
pub use rsm_webapi_host::history::{HistoryEntry, HistoryList, MAX_STATE_BYTES as MAX_HISTORY_STATE_BYTES};
mod shadow_selection;
pub use rsm_webapi_host::files::{ChosenFile, FileSpan};
pub use rsm_webapi_host::netinfo;
mod trusted;
mod uadata;
mod violation;
mod window;
mod worker_thread;

pub use canvas::{MAX_CANVAS_BYTES, MAX_CANVAS_SIDE};
pub use canvas_api::*;
pub use canvas_path::MAX_PATH_POINTS;
pub use csp::Policy as CspPolicy;
pub use custom::candidate_scans;
pub use cx::DocSlot as Tree;
pub use editing::UserEdit;
pub use forms::ControlState;
pub use frames::frame_key;
pub use gl_backend::{CanvasLayer, GlPixelFormat, GlPixels, RemoteGl, WebGlBackend};
pub use global::WindowOptions;
pub use host::*;
pub use idb::{extract as idb_extract, extractor as idb_extractor, injector as idb_injector};
pub use input::{Modifiers, MouseData, TrustedEvent};
pub use message::{MAX_MESSAGE_PORTS, validate as validate_message};
#[doc(hidden)] // solo para pruebas
pub use rsm_webapi_cache::set_in_flight_limit_for_tests as cache_in_flight_limit_for_tests;
pub use rsm_webapi_host::csp::redirect_allowed as csp_redirect_allowed;
pub use rsm_webapi_host::csp::{
    CONNECT as CSP_CONNECT, FONT as CSP_FONT, IMG as CSP_IMG, MEDIA as CSP_MEDIA, SCRIPT as CSP_SCRIPT, STYLE as CSP_STYLE, STYLE_ATTR as CSP_STYLE_ATTR,
    WORKER as CSP_WORKER, violation_message as csp_violation_message,
};
pub use rsm_webapi_host::csp::{Disposition as CspDisposition, enforced_lists as csp_enforced_lists, evaluate as csp_evaluate};
pub use rsm_webapi_media::media::VideoFrame;
pub use rsm_webapi_media::session::SessionInfo;
pub use rsm_webapi_media::texttracks::{CueState, ShownCue, TrackChoice};
pub use rsm_webapi_navigation::history::Outcome as NavigateOutcome;
pub use scripts::ScriptOutcome;
pub use uadata::{UaData, set_ua_data};
#[doc(hidden)] // solo para pruebas
pub use wasm::{keep_natives_for_tests as wasm_keep_natives_for_tests, natives_for_tests as wasm_natives_for_tests};
pub use wasm::{memory_in_use as wasm_memory_in_use, set_memory_cap as set_wasm_memory_cap};
#[doc(hidden)] // para las pruebas
pub use window::Agent;
pub use window::HeldMessage;
pub use window::NewIn;
pub use window::Window;
pub use window_api::{HARDWARE_CONCURRENCY, USER_AGENT, WINDOW_CHROME_DEFAULT, approximated_device_memory, set_identity, set_physical_memory_mb, user_agent};
pub use worker::PageBudget;
pub use worker::{MAX_WORKERS, WORKER_HEAP_BYTES, WORKERS_TOTAL_HEAP_BYTES};
