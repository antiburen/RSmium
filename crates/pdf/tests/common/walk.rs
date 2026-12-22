//! Recorrido comun de un documento para el fuzz y el corpus: abrir, paginas y contenidos.

use rsm_pdf::{Document, Error, FontSource, Limits, Object};

#[derive(Debug, Default)]
pub struct Walk {
    pub opened: bool,
    pub password: bool,
    pub pages: usize,
    /// Todas las paginas con todos sus contenidos decodificados.
    pub contents_ok: bool,
    /// Paginas pintadas (y rasterizadas) sin error.
    pub painted: usize,
    /// Paginas pintadas con algo que no es blanco.
    pub inked: usize,
    /// Cosas que las paginas no pudieron pintar.
    pub skipped: u64,
    pub error: Option<Error>,
}

/// Pintar las paginas recorridas: escala y fuentes.
pub struct Paint<'a> {
    pub scale: f64,
    pub fonts: &'a dyn FontSource,
}

/// Abre `data` y decodifica los contenidos de hasta `max_pages` paginas.
pub fn walk(data: Vec<u8>, limits: Limits, max_pages: usize) -> Walk {
    walk_with(data, limits, max_pages, None)
}

/// Como [`walk`], y ademas pinta y rasteriza esas paginas.
pub fn walk_with(data: Vec<u8>, limits: Limits, max_pages: usize, paint: Option<Paint<'_>>) -> Walk {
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
    if let Some(paint) = paint {
        let before = doc.work();
        for p in pages.iter().take(max_pages) {
            let r = doc.render(p, paint.scale, paint.fonts);
            assert!(r.width >= 1 && r.height >= 1 && r.width <= rsm_pdf::render::MAX_PAGE_SIDE && r.height <= rsm_pdf::render::MAX_PAGE_SIDE);
            match r.error {
                None => w.painted += 1,
                Some(ref e) => w.error = Some(e.clone()),
            }
            w.skipped += u64::from(r.skipped);
            let px = super::raster::raster(r);
            w.inked += usize::from(px.data.as_chunks::<4>().0.iter().any(|p| p[0] < 250 || p[1] < 250 || p[2] < 250));
        }
        // Pintar usa el presupuesto de cada pagina, no el del documento.
        assert_eq!(doc.work(), before, "pintar gasto el presupuesto del documento");
    }
    let (steps, decoded) = doc.work();
    assert!(steps <= doc.limits().max_steps && decoded <= doc.limits().max_decoded_total, "trabajo fuera de presupuesto");
    w
}
