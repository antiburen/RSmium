//! Lo que se dejo en los formularios: el motor se lo da al integrador y lo devuelve al documento
//! que se vuelve a cargar (vuelta atras o sesion restaurada). Que se guarda y que no lo decide
//! [`rsm_editing::form_memory`].

use crate::page::{Doc, Page};
use rsm_editing::form_memory::{self, Restore, SavedControl};
use rsm_editing::forms;

/// Lo que falta por devolver al documento que se carga.
pub(crate) struct FormRestore {
    /// La direccion del documento en que se guardo: a otro no se le da nada.
    url: String,
    left: Vec<SavedControl>,
    /// Ya se intento al acabar de leer el documento.
    pub(crate) tried: bool,
}

impl Page {
    /// Cambia cuando puede haber cambiado lo que devuelve [`Page::save_forms`].
    pub fn forms_revision(&self) -> u64 {
        self.doc.as_ref().map_or(0, |d| d.view.shared.forms.borrow().revision())
    }

    /// La direccion del documento y lo que merece guardarse de sus controles. No mira los marcos.
    pub fn save_forms(&self) -> Option<(String, Vec<SavedControl>)> {
        let d = self.doc.as_ref()?;
        let controls = form_memory::save(d.dom.doc(), &d.view.shared.forms.borrow(), &d.base);
        Some((d.url.to_string(), controls))
    }

    /// El proximo documento, si su direccion es `url`, recibe lo que se guardo en ella.
    pub fn restore_forms(&mut self, url: String, controls: Vec<SavedControl>) {
        self.form_restore = (!controls.is_empty()).then_some(FormRestore { url, left: controls, tried: false });
    }
}

impl Doc {
    /// Devuelve lo guardado a los controles que ya esten: al acabar de leer el documento y, con
    /// `last`, otra vez al terminar la carga (los que un script anade entretanto).
    pub(crate) fn restore_forms(&mut self, last: bool) {
        let Some(mut pending) = self.form_restore.take() else { return };
        if pending.url != self.url.as_str() {
            return;
        }
        pending.tried = true;
        let shared = self.view.shared.clone();
        let (found, left) = form_memory::matches(self.dom.doc(), &shared.forms.borrow(), &self.base, pending.left);
        for (n, restore) in found {
            if self.dom.scripted() {
                let (mut value, mut checked, mut selected) = (None, None, None);
                match restore {
                    Restore::Value(v) => value = Some(v),
                    Restore::Checked(on) => checked = Some(on),
                    Restore::Selected(at) => {
                        let list = forms::choices(self.dom.doc(), n);
                        selected = Some(at.iter().filter_map(|&i| list.get(i).map(|c| c.node)).collect::<Vec<_>>());
                    }
                }
                self.js(move |w| w.restore_control(n, value, checked, selected));
            } else {
                let doc = self.dom.doc();
                shared.forms.borrow_mut().restore(doc, n, &restore);
                self.view.control_changed(doc, n);
                self.view.content_resized(doc, n);
            }
        }
        if !last && !left.is_empty() {
            pending.left = left;
            self.form_restore = Some(pending);
        }
    }
}
