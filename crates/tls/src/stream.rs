//! [`Client`] sobre un transporte bloqueante (`Read + Write`, normalmente un `TcpStream`).
//!
//! Un plazo de lectura que vence (`TimedOut` o `WouldBlock`) se devuelve tal cual y no rompe la
//! conexion: lo leido a medias se queda en el buffer y la siguiente lectura sigue donde iba (el
//! bucle de HTTP/2 lee con plazos cortos).
//!
//! Un cierre de TCP sin `close_notify` tras el handshake y entre registros es el fin de los datos
//! (`Ok(0)`), como en Chrome y Schannel: muchos servidores no envian `close_notify`. Quien lee decide
//! con su propio formato si falto algo (HTTP/1: `Content-Length` o el ultimo trozo); lo dice
//! [`TlsStream::closed_without_notify`]. A mitad de un registro, o en el handshake, es un error.

use std::io::{self, Read, Write};
use std::sync::Arc;

use crate::client::{Client, ClientConfig, ConnectionInfo};
use crate::error::Error;

/// Lectura maxima de una vez del transporte.
const READ_CHUNK: usize = 32 * 1024;

/// Flujo TLS 1.3 de cliente.
pub struct TlsStream<S> {
    pub(crate) conn: Client,
    pub(crate) io: S,
    pub(crate) buf: Vec<u8>,
    pub(crate) info: Option<ConnectionInfo>,
    pub(crate) write_broken: bool,
    pub(crate) unclean_eof: bool,
}

impl<S: Read + Write> TlsStream<S> {
    /// Hace el handshake con `server_name` sobre `io`. Un plazo que vence aqui es un error.
    pub fn connect(io: S, config: Arc<ClientConfig>, server_name: &str) -> Result<TlsStream<S>, Error> {
        let conn = Client::new(config, server_name)?;
        TlsStream::handshake(io, conn)
    }

    pub(crate) fn handshake(io: S, conn: Client) -> Result<TlsStream<S>, Error> {
        let mut s = TlsStream { conn, io, buf: vec![0; READ_CHUNK], info: None, write_broken: false, unclean_eof: false };
        while s.conn.is_handshaking() {
            s.flush_out().map_err(Error::Io)?;
            let n = loop {
                match s.io.read(&mut s.buf) {
                    Ok(n) => break n,
                    Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                    Err(e) => return Err(Error::Io(e)),
                }
            };
            if n == 0 {
                return Err(Error::UnexpectedEof);
            }
            let r = s.conn.receive(&s.buf[..n]);
            // La alerta, si la hay, sale antes de devolver el error.
            let _ = s.flush_out();
            r?;
        }
        s.flush_out().map_err(Error::Io)?;
        s.info = s.conn.info();
        Ok(s)
    }

    /// El servidor cerro la conexion sin `close_notify` (ver el comentario del modulo).
    pub fn closed_without_notify(&self) -> bool {
        self.unclean_eof
    }

    pub fn info(&self) -> Option<&ConnectionInfo> {
        self.info.as_ref()
    }

    pub fn get_ref(&self) -> &S {
        &self.io
    }

    pub fn get_mut(&mut self) -> &mut S {
        &mut self.io
    }

    fn flush_out(&mut self) -> io::Result<()> {
        if !self.conn.has_output() {
            return Ok(());
        }
        if self.write_broken {
            return Err(io::Error::new(io::ErrorKind::BrokenPipe, "TLS: conexion rota"));
        }
        let out = self.conn.take_output();
        // Un registro escrito a medias deja la conexion inservible.
        self.io.write_all(&out).inspect_err(|_| self.write_broken = true)?;
        self.io.flush()
    }

    /// Envia `close_notify`.
    pub fn shutdown(&mut self) -> io::Result<()> {
        self.conn.close();
        self.flush_out()
    }
}

impl<S: Read + Write> Read for TlsStream<S> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        if out.is_empty() {
            return Ok(0);
        }
        loop {
            let n = self.conn.read(out);
            if n > 0 {
                return Ok(n);
            }
            if self.conn.is_failed() {
                let _ = self.flush_out();
                return Err(io::Error::new(io::ErrorKind::InvalidData, "TLS: conexion fallida"));
            }
            if self.conn.peer_closed() || self.unclean_eof {
                return Ok(0);
            }
            let got = match self.io.read(&mut self.buf) {
                Ok(0) if self.conn.at_record_boundary() => {
                    self.unclean_eof = true;
                    return Ok(0);
                }
                Ok(0) => return Err(Error::UnexpectedEof.into()),
                Ok(n) => n,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                // Tambien un plazo vencido: lo recibido a medias se queda para la siguiente.
                Err(e) => return Err(e),
            };
            let r = self.conn.receive(&self.buf[..got]);
            // Respuestas a KeyUpdate o la alerta del error.
            let f = self.flush_out();
            r?;
            f?;
        }
    }
}

impl<S: Read + Write> Write for TlsStream<S> {
    fn write(&mut self, data: &[u8]) -> io::Result<usize> {
        self.conn.write(data)?;
        self.flush_out()?;
        Ok(data.len())
    }

    fn flush(&mut self) -> io::Result<()> {
        self.flush_out()
    }
}
