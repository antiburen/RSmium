//! El selector de `<input type=file>` y la confirmacion antes de dar una carpeta. Las rutas no
//! salen del proceso navegador.

use super::*;
use crate::dialogs::PageDialog;
use rsm_protocol::{DialogKind, PageId};
use rsm_sys::window::dialog::{DialogOwner, FileFilter};

/// Los filtros del dialogo para el atributo `accept`: lo admitido y, como en Chrome, todo.
fn filters(accept: &str) -> Vec<FileFilter> {
    let extensions = rsm_host::accepted_extensions(accept);
    let mut out = Vec::new();
    if !extensions.is_empty() {
        let patterns: Vec<String> = extensions.iter().map(|e| format!("*.{e}")).collect();
        out.push(FileFilter { name: s::ACCEPTED_FILES.to_string(), patterns: patterns.join(";") });
    }
    out.push(FileFilter { name: s::ALL_FILES.to_string(), patterns: "*.*".into() });
    out
}

/// Lo que se pide al usuario en el dialogo de Windows.
struct Ask {
    title: String,
    filters: Vec<FileFilter>,
    multiple: bool,
    folder: bool,
    remember: bool,
}

/// La unica llamada al dialogo de Windows para una pagina, en su propio hilo para no parar las
/// demas pestanas. En el modo de prueba no se llega aqui. `false`: no se pudo abrir.
fn native_chooser(owner: DialogOwner, ask: Ask, reply: impl FnOnce(Option<Vec<std::path::PathBuf>>) + Send + 'static) -> bool {
    std::thread::Builder::new()
        .name("rsm-dialog".into())
        .spawn(move || {
            let chosen = rsm_sys::window::dialog::choose(owner, &ask.title, &ask.filters, ask.multiple, ask.folder, ask.remember);
            reply(chosen.ok().filter(|p| !p.is_empty()));
        })
        .is_ok()
}

/// Lo que la interfaz sabe de un selector que pide una pagina.
pub(super) struct Request {
    pub chooser: u32,
    pub multiple: bool,
    pub directory: bool,
    pub accept: String,
    pub origin: String,
    pub embedded: bool,
}

impl App {
    /// La pagina de la pestana `t` pide elegir archivos: solo con su pestana a la vista.
    pub(super) fn file_chooser(&mut self, w: usize, t: usize, page: PageId, r: Request) {
        let win = &self.windows[w];
        let tab = &win.tabs[t];
        let watched = t == win.active && tab.page == Some(page) && matches!(tab.view, View::Web);
        let focused = win.focused || self.s.test;
        if !watched || !focused || tab.question().is_some() || tab.dialog.is_some() || tab.hung || win.win.is_minimized() {
            return self.s.procs.files_chosen(r.chooser, None);
        }
        // En el modo de prueba se contesta con lo que dejo la orden `elegir`; sin nada, cancelar.
        if self.s.test {
            let paths = self.s.test_files.pop_front().filter(|p| !p.is_empty());
            return self.s.procs.files_chosen(r.chooser, paths);
        }
        let ask = Ask {
            title: s::chooser_title(&r.origin, r.embedded, r.multiple, r.directory),
            filters: filters(&r.accept),
            multiple: r.multiple,
            folder: r.directory,
            remember: !win.incognito,
        };
        let owner = DialogOwner::of(&win.win);
        let reply = self.s.procs.file_chooser_reply(r.chooser);
        if !native_chooser(owner, ask, reply) {
            self.s.procs.files_chosen(r.chooser, None);
        }
    }

    /// El dialogo del navegador antes de dar a la pagina una carpeta entera.
    pub(super) fn folder_confirm(&mut self, w: usize, t: usize, page: PageId, chooser: u32, count: usize, origin: &str) {
        let tab = &self.windows[w].tabs[t];
        if tab.dialog.is_some() || tab.page != Some(page) {
            return self.s.procs.folder_confirmed(chooser, false);
        }
        let doc = self.s.procs.page_doc(page);
        let text = s::upload_folder_text(origin, false);
        let mut dialog = PageDialog::new(page, 0, DialogKind::Confirm, &text, s::upload_folder_title(count), "").without_script(doc);
        dialog.upload = Some(chooser);
        let win = &mut self.windows[w];
        win.tabs[t].dialog = Some(dialog);
        if t == win.active {
            win.blur_omnibox();
            win.focus = Focus::Dialog;
        }
        win.redraw();
    }
}
