//! Descargas que esperan plaza porque ya hay el maximo en curso. Como en Chrome, van por orden de
//! llegada y no salen en la lista hasta que empiezan.
//!
//! Una peticion GET o HEAD sin cuerpo suelta su respuesta al ponerse en cola (asi no ocupa una de
//! las 6 conexiones del servidor ni un hilo de red) y se pide de nuevo cuando le llega el turno: una
//! peticion mas al servidor que en Chrome. Las demas (un formulario POST) no se pueden repetir: su
//! respuesta queda en pausa sin leerla, y solo caben [`MAX_PAUSED`] asi por perfil.

use crate::app::nav::Decision;
use crate::app::tab::NavInFlight;
use rsm_net::{Canceller, ResponseHead};
use rsm_url::Url;
use std::collections::VecDeque;
use std::sync::mpsc::Sender;

/// Respuestas en pausa por perfil como mucho: cada una tiene una conexion y un hilo de red.
pub(crate) const MAX_PAUSED: usize = 8;

/// Respuesta de una navegacion que acaba en descarga, aun sin leer.
pub(crate) struct Held {
    pub head: Box<ResponseHead>,
    pub decide: Sender<Decision>,
    pub cancel: Option<Canceller>,
    /// GET o HEAD sin cuerpo: se puede pedir de nuevo.
    pub idempotent: bool,
}

impl Held {
    /// Descarta la respuesta.
    pub fn reject(self) {
        let _ = self.decide.send(Decision::Cancel);
        if let Some(c) = self.cancel {
            c.cancel();
        }
    }
}

pub(crate) enum Waiting {
    /// Se pide de nuevo, con el nombre que propuso la respuesta original.
    Again { url: Url, name: String, validator: Option<String> },
    /// La respuesta original, en pausa.
    Paused(Held),
}

pub(crate) struct Queued {
    pub incognito: bool,
    pub what: Waiting,
    /// Sitio cuya descarga automatica gratis se gasta al empezar, no antes.
    pub free: Option<String>,
}

#[derive(Default)]
pub(crate) struct DownloadQueue {
    list: VecDeque<Queued>,
}

impl DownloadQueue {
    pub fn len(&self) -> usize {
        self.list.len()
    }

    pub fn is_empty(&self) -> bool {
        self.list.is_empty()
    }

    /// Si el perfil tiene descargas esperando (las nuevas van detras).
    pub fn has(&self, incognito: bool) -> bool {
        self.list.iter().any(|q| q.incognito == incognito)
    }

    /// Si una descarga que espera ya tiene apartada la gratis de `origin`.
    pub fn reserves(&self, incognito: bool, origin: &str) -> bool {
        self.list.iter().any(|q| q.incognito == incognito && q.free.as_deref() == Some(origin))
    }

    /// Pone en cola la respuesta de una navegacion. Si no se puede pedir de nuevo y ya hay
    /// [`MAX_PAUSED`] en pausa, la devuelve.
    pub fn push(&mut self, incognito: bool, held: Held, free: Option<String>) -> Result<(), Held> {
        let what = if held.idempotent {
            let (url, name, validator) = (held.head.url.clone(), suggested_name(&held.head), validator(&held.head));
            held.reject();
            Waiting::Again { url, name, validator }
        } else if self.list.iter().filter(|q| q.incognito == incognito && matches!(q.what, Waiting::Paused(_))).count() >= MAX_PAUSED {
            return Err(held);
        } else {
            Waiting::Paused(held)
        };
        self.list.push_back(Queued { incognito, what, free });
        Ok(())
    }

    /// Pone en cola una descarga que pide el navegador (sin respuesta aun).
    pub fn push_url(&mut self, incognito: bool, url: Url, name: String) {
        self.list.push_back(Queued { incognito, what: Waiting::Again { url, name, validator: None }, free: None });
    }

    /// La primera que espera de un perfil con plaza (`room[incognito]`).
    pub fn take(&mut self, room: [bool; 2]) -> Option<Queued> {
        let i = self.list.iter().position(|q| room[q.incognito as usize])?;
        self.list.remove(i)
    }

    /// Olvida las del perfil (al cerrar la ultima ventana de incognito).
    pub fn forget(&mut self, incognito: bool) {
        for q in std::mem::take(&mut self.list) {
            match q.what {
                Waiting::Paused(h) if q.incognito == incognito => h.reject(),
                _ if q.incognito == incognito => {}
                _ => self.list.push_back(q),
            }
        }
    }
}

/// Si entre las navegaciones `navs` hay una pedida antes que la numero `id`, con gesto del usuario
/// o sin el, que sigue sin respuesta y es de `site` o de la misma pulsacion (`click`: un marco de
/// otro sitio y la pagina comparten pulsacion, no sitio). Las descargas automaticas se deciden por
/// el orden en que se pidieron, no por el orden en que llegan sus respuestas: la de la pagina espera
/// a la del usuario pedida antes, y la del usuario no le quita la gratis a una pedida antes que ella.
pub(crate) fn asked_before<'a>(mut navs: impl Iterator<Item = &'a NavInFlight>, id: u64, site: &str, click: Option<(u64, u64)>, gesture: bool) -> bool {
    navs.any(|n| {
        let related = n.initiator.as_deref() == Some(site) || (click.is_some() && n.click == click);
        n.id < id && n.gesture == gesture && n.doc.is_none() && related
    })
}

/// La descarga que no puede esperar turno: falla a la vista, con su motivo, no en silencio.
pub(crate) fn refused(id: u64, incognito: bool, held: Held) -> crate::app::Download {
    let rec = crate::profile::DownloadRecord {
        id,
        url: held.head.url.as_str().chars().take(2048).collect(),
        path: String::new(),
        name: suggested_name(&held.head),
        received: 0,
        total: 0,
        state: crate::profile::DL_FAILED,
        started: crate::profile::now(),
    };
    held.reject();
    let reason = Some(crate::strings::dl_too_many_waiting());
    crate::app::Download { id, incognito, rec, cancel: None, validator: None, partial: None, reason }
}

/// Nombre que propone la respuesta (`Content-Disposition`, si no la URL y el tipo).
pub(crate) fn suggested_name(head: &ResponseHead) -> String {
    let mime = crate::host::broker::mime_essence(head.headers.get("content-type").unwrap_or(""));
    crate::downloads::suggested_name(head.headers.get("content-disposition"), &head.url, &mime)
}

/// Validador con el que reanudar una descarga: un `ETag` fuerte o, si no, `Last-Modified`.
pub(crate) fn validator(head: &ResponseHead) -> Option<String> {
    let etag = head.headers.get("etag").map(str::trim).filter(|e| !e.is_empty() && !e.starts_with("W/"));
    etag.or_else(|| head.headers.get("last-modified").map(str::trim)).filter(|v| v.len() <= 256).map(str::to_string)
}

/// Gasta en `list` la descarga automatica gratis de `origin`, si la tenia apartada (y cabe).
pub(crate) fn spend_free(list: &mut Vec<String>, origin: Option<String>, max: usize) {
    let Some(origin) = origin else { return };
    if !list.contains(&origin) && list.len() < max {
        list.push(origin);
    }
}
