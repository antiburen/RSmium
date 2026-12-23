//! Archivos SVG de los que un `<use href="archivo.svg#id">` toma un simbolo.

use super::{Hidden, MAX_SVG_BYTES, document, stylesheet};
use rsm_css::StyleEngine;
use rsm_dom::Document;
use std::collections::HashMap;
use std::rc::Rc;

/// Archivos distintos que admite una pagina.
const MAX_FILES: usize = 16;

pub(crate) struct Sprite {
    pub doc: Document,
    pub styles: Option<(StyleEngine, Hidden)>,
    /// Su URL: de ella parten las rutas que cite.
    pub url: Rc<str>,
}

/// Los de una pagina. `None`: pedido y sin llegar, o no se pudo usar.
#[derive(Default)]
pub(crate) struct Sprites {
    files: HashMap<Rc<str>, Option<Rc<Sprite>>>,
    wanted: Vec<Rc<str>>,
    /// Imagenes que citan los archivos y aun no se han pedido.
    images: Vec<Rc<str>>,
}

impl Sprites {
    /// El archivo, si ya esta. La primera vez queda apuntado para pedirlo.
    pub fn get(&mut self, url: &str) -> Option<Rc<Sprite>> {
        if let Some(s) = self.files.get(url) {
            return s.clone();
        }
        if self.files.len() < MAX_FILES {
            let url: Rc<str> = url.into();
            self.files.insert(url.clone(), None);
            self.wanted.push(url);
        }
        None
    }

    pub fn take_wanted(&mut self) -> Vec<Rc<str>> {
        std::mem::take(&mut self.wanted)
    }

    pub fn want_image(&mut self, url: &Rc<str>) {
        if !self.images.contains(url) {
            self.images.push(url.clone());
        }
    }

    pub fn take_images(&mut self) -> Vec<Rc<str>> {
        std::mem::take(&mut self.images)
    }

    pub fn receive(&mut self, url: &str, bytes: &[u8]) {
        if bytes.len() > MAX_SVG_BYTES {
            return;
        }
        let Some(doc) = document(bytes) else { return };
        let styles = stylesheet(&doc.0, doc.1);
        if let Some(s) = self.files.get_mut(url) {
            *s = Some(Rc::new(Sprite { doc: doc.0, styles, url: url.into() }));
        }
    }
}
