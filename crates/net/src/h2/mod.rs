//! HTTP/2 (RFC 9113) sobre TLS con ALPN `h2`.

pub(crate) mod conn;
pub(crate) mod frame;
pub(crate) mod hpack;
mod hpack_tables;

pub(crate) use conn::{H2Conn, H2Stream};
