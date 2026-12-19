//! Recorrido comun de un documento para el fuzz y el corpus: abrir, paginas y contenidos.

use rsm_pdf::{Document, Error, Limits, Object};

#[derive(Debug, Default)]
pub struct Walk {
    pub opened: bool,
    pub password: bool,
    pub pages: usize,
    /// Todas las paginas con todos sus contenidos decodificados.
    pub contents_ok: bool,
    pub error: Option<Error>,
}

/// Abre `data` y decodifica los contenidos de hasta `max_pages` paginas.
pub fn walk(data: Vec<u8>, limits: Limits, max_pages: usize) -> Walk {
    let mut w = Walk::default();
    let doc = match Document::open(data, limits) {
        Ok(d) => d,
        Err(e) => {
            w.password = e == Error::Password;
            w.error = Some(e);
            return w;
        }
    };
    w.opened = true;
    let pages = match doc.pages() {
        Ok(p) => p,
        Err(e) => {
            w.error = Some(e);
            return w;
        }
    };
    w.pages = pages.len();
    w.contents_ok = !pages.is_empty();
    for p in pages.iter().take(max_pages) {
        let Some(c) = p.dict.get("Contents") else { continue };
        let c = match doc.resolve(c) {
            Ok(c) => c,
            Err(e) => {
                w.contents_ok = false;
                w.error = Some(e);
                continue;
            }
        };
        let list: Vec<Object> = match c {
            Object::Array(a) => a,
            o => vec![o],
        };
        for s in list.iter().take(256) {
            let r = doc.resolve(s).and_then(|s| match s.as_stream() {
                Some(st) => doc.stream_bytes(st).map(|_| ()),
                None => Ok(()),
            });
            if let Err(e) = r {
                w.contents_ok = false;
                w.error = Some(e);
            }
        }
    }
    let (steps, decoded) = doc.work();
    assert!(steps <= doc.limits().max_steps && decoded <= doc.limits().max_decoded_total, "trabajo fuera de presupuesto");
    w
}
