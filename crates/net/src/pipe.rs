//! El cuerpo de peticion que no esta en memoria ([`crate::BodySource`]): un hilo lo lee por delante
//! de la red, con pocos trozos en memoria, y quien lo envia toma lo que ya hay.

use crate::request::BodySource;
use std::io::{self, ErrorKind};
use std::sync::Arc;
use std::sync::mpsc::{self, Receiver, RecvTimeoutError, TryRecvError};
use std::time::Duration;

const CHUNK: usize = 256 << 10;
/// Trozos leidos y en cola.
const AHEAD: usize = 2;
/// Memoria que ocupa como mucho un envio de estos: la cola, el trozo que se lee y el que sale.
pub const STREAM_MEMORY: u64 = ((AHEAD + 2) * CHUNK) as u64;

/// Un envio en marcha. Al soltarlo, el hilo deja de leer y suelta la fuente.
pub(crate) struct Feed {
    rx: Receiver<io::Result<Vec<u8>>>,
    chunk: Vec<u8>,
    at: usize,
    failed: Option<ErrorKind>,
}

impl Feed {
    /// Empieza a leer `source` desde el principio: exactamente lo que dijo que mide.
    pub(crate) fn start(source: Arc<dyn BodySource>) -> io::Result<Feed> {
        let (tx, rx) = mpsc::sync_channel(AHEAD);
        std::thread::Builder::new().name("rsm-upload".into()).spawn(move || {
            let mut left = source.len();
            let mut reader = match source.open() {
                Ok(r) => r,
                Err(e) => {
                    let _ = tx.send(Err(e));
                    return;
                }
            };
            while left > 0 {
                let n = left.min(CHUNK as u64) as usize;
                let mut chunk = vec![0; n];
                // Si da menos, es un error: nunca se rellena.
                let read = reader.read_exact(&mut chunk).map(|()| chunk);
                let failed = read.is_err();
                if tx.send(read).is_err() || failed {
                    return;
                }
                left -= n as u64;
            }
        })?;
        Ok(Feed { rx, chunk: Vec::new(), at: 0, failed: None })
    }

    /// Lo leido que aun no ha salido; vacio si la fuente todavia no lo tiene (tras esperarlo `wait`
    /// como mucho). Solo se pide mientras falte cuerpo: que no haya mas es un error.
    pub(crate) fn ready(&mut self, wait: Option<Duration>) -> io::Result<&[u8]> {
        if self.at >= self.chunk.len() && self.failed.is_none() {
            let next = match wait {
                Some(wait) => match self.rx.recv_timeout(wait) {
                    Ok(next) => Some(next),
                    Err(RecvTimeoutError::Timeout) => None,
                    Err(RecvTimeoutError::Disconnected) => Some(Err(ErrorKind::UnexpectedEof.into())),
                },
                None => match self.rx.try_recv() {
                    Ok(next) => Some(next),
                    Err(TryRecvError::Empty) => None,
                    Err(TryRecvError::Disconnected) => Some(Err(ErrorKind::UnexpectedEof.into())),
                },
            };
            match next {
                Some(Ok(chunk)) => (self.chunk, self.at) = (chunk, 0),
                Some(Err(e)) => self.failed = Some(e.kind()),
                None => {}
            }
        }
        match self.failed {
            Some(kind) => Err(kind.into()),
            None => Ok(self.chunk.get(self.at..).unwrap_or_default()),
        }
    }

    /// Salieron `n` bytes de lo que dio [`Self::ready`].
    pub(crate) fn advance(&mut self, n: usize) {
        self.at += n;
    }
}
