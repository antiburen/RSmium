//! Red: HTTP, cookies, cache, HSTS y politica de privacidad
//!
//! Cliente HTTP/1.1 y HTTP/2 sobre `std::net` y TLS de Schannel (`rsm-sys`). El integrador crea un
//! [`Client`], lanza [`Request`]s con [`Client::fetch`] y recibe [`Event`]s por el [`Fetch`] devuelto.
//!
//! Politica por defecto: HTTPS primero (HTTP solo con autorizacion del integrador), HSTS,
//! contenido mixto bloqueado, cookies de terceros bloqueadas, `strict-origin-when-cross-origin`,
//! proteccion de red local sobre la IP resuelta y ninguna peticion que no pida el integrador.
#![forbid(unsafe_code)]
#![doc(test(attr(forbid(unsafe_code))))]

pub mod cache;
mod clear;
mod client;
mod client_hints;
mod connect;
mod cookie_watch;
pub mod cookies;
mod decode;
mod error;
mod fed;
mod fetch;
mod follow;
mod h1;
mod h2;
pub mod headers;
mod held;
pub mod hsts;
pub mod isolation;
pub mod netlog;
pub mod orb;
pub mod permissions_policy;
mod pipe;
mod policy;
mod pool;
mod request;
mod response;
#[cfg(test)]
mod retry_tests;
mod schemes;
mod store;
pub mod time;
pub mod timing;
mod tls;
pub mod uploads;
pub mod ws;
mod wsframe;

pub use clear::ClearFilter;
pub use client::{Client, Config, Preconnect, Proxy};
pub use client_hints::ClientHints;
pub use connect::address_space;
#[cfg(feature = "pruebas")]
pub use connect::test_h2c_port;
#[cfg(feature = "pruebas")]
pub use connect::test_public_port;
pub use error::{BlockReason, CertErrorKind, NetError, TimeoutPhase};
pub use fed::{Feed, Feeder};
pub use follow::Chain;
pub use headers::Headers;
pub use pipe::STREAM_MEMORY;
pub use policy::{CHROME_MAJOR, compute_referrer, default_user_agent};
pub use request::{
    AddressSpace, Body, BodySource, BodyStore, CacheMode, CredentialsMode, Destination, Method, Mode, Priority, RedirectCheck, RedirectMode, ReferrerPolicy,
    Request, UploadProgress,
};
pub use response::{Canceller, ContentRange, Event, Fetch, HttpVersion, ResponseHead, ResponseType, SecurityInfo};
pub use rsm_sys::tls::{CertificateInfo, ConnectionInfo, TlsVersion};
/// El servidor TLS de pruebas (con su CA y su verificador), para las de quien usa este crate.
#[cfg(feature = "pruebas")]
pub use rsm_tls::server as test_tls_server;
pub use schemes::{DataUrl, parse_data_url};
pub use timing::{BodyTiming, Timing};
#[cfg(feature = "pruebas")]
pub use tls::{TlsProbe, test_tls_probe, test_tls_verifier};
pub use ws::{
    MAX_MESSAGE as WS_MAX_MESSAGE, MAX_QUEUED_OUT as WS_MAX_QUEUED_OUT, SendError as WsSendError, WebSocket, WsController, WsEvent, WsRequest,
    valid_close_code as ws_valid_close_code,
};
