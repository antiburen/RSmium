//! Gestor de contrasenas y autorrelleno en la interfaz: sugerencias bajo el campo con el foco,
//! burbuja de guardar o actualizar, y las acciones de las paginas internas.
//!
//! Las credenciales salen hacia un renderer solo en `fill`, tras un clic del usuario en la lista
//! que dibuja el navegador, y `Processes::autofill_fill` comprueba otra vez documento y origen.

use crate::app::window::{BrowserWindow, Focus, Hit};
use crate::app::{App, Shared};
use crate::passwords::addresses::{Address, AddressBook};
use crate::passwords::clipboard::{SecretCopy, System};
use crate::passwords::store::{PREF_ADDRESSES, PREF_INCOGNITO, PREF_OFFER_SAVE};
use crate::passwords::{Offer, PasswordStore, csv, generator};
use crate::strings as s;
use crate::ui::{Align, Icon, Painter, origin, theme::Theme};
use rsm_gfx::Rect;
use rsm_protocol::autofill::{AutofillField, FieldRole, SubmittedForm};
use rsm_protocol::{DocumentId, PageId};
use rsm_sys::window::EventLoop;
use rsm_url::Origin;
use std::collections::HashMap;
use std::time::{Duration, Instant};

/// Una comprobacion de identidad vale este tiempo (como en Chrome).
const REAUTH_VALID: Duration = Duration::from_secs(60);
/// Filas maximas de la lista de sugerencias.
const MAX_ROWS: usize = 8;

/// Accion de las paginas de contrasenas y direcciones.
#[derive(Clone, Debug, PartialEq)]
pub enum PwAction {
    Reveal(usize),
    Copy(usize),
    Edit(usize),
    Delete(usize),
    SaveEdit,
    CancelEdit,
    /// Pasa el teclado al campo `n` del formulario en edicion.
    EditField(usize),
    ExportAsk,
    Export,
    Import,
    RemoveNever(String),
    Pref(u32),
    AddAddress,
    RemoveAddress(usize),
}

#[derive(Clone, Debug, PartialEq)]
pub enum Item {
    Credential(usize),
    Generate,
    Address(usize),
    Manage,
}

/// Lista de sugerencias abierta bajo un campo.
pub struct Suggest {
    pub tab: u64,
    pub frame: PageId,
    pub doc: DocumentId,
    pub field: AutofillField,
    pub origin: Origin,
    pub items: Vec<Item>,
}

/// Formulario en edicion en una pagina interna.
#[derive(Clone, Debug)]
pub enum EditTarget {
    Credential(usize),
    Address,
}

pub struct AutofillState {
    pub store: PasswordStore,
    pub addresses: AddressBook,
    copy: SecretCopy,
    pub suggest: Option<Suggest>,
    /// Burbuja de guardar o actualizar por pestana.
    pub bubbles: HashMap<u64, Offer>,
    /// Indices que se ven en claro en la pagina de contrasenas.
    pub revealed: Vec<usize>,
    reauth_until: Option<Instant>,
    /// En modo de prueba el dialogo del sistema nunca se muestra: esto hace sus veces.
    pub test_reauth: Option<bool>,
    pub test: bool,
    pub export_warning: bool,
    pub message: Option<String>,
    pub editing: Option<EditTarget>,
    /// Lo que ocurrio, para los guiones de prueba (sin secretos).
    pub log: Vec<String>,
}

impl AutofillState {
    pub fn open(dir: Option<&std::path::Path>, test: bool) -> AutofillState {
        AutofillState {
            store: PasswordStore::open(dir),
            addresses: AddressBook::open(dir),
            copy: SecretCopy::default(),
            suggest: None,
            bubbles: HashMap::new(),
            revealed: Vec::new(),
            reauth_until: None,
            test_reauth: None,
            test,
            export_warning: false,
            message: None,
            editing: None,
            log: Vec::new(),
        }
    }

    pub fn save(&mut self) {
        self.store.save();
        self.addresses.save();
    }

    fn note(&mut self, what: String) {
        if self.test {
            self.log.push(what);
        }
    }

    /// Credenciales de `origin` que se pueden ofrecer en la ventana.
    fn offers_allowed(&self, incognito: bool) -> bool {
        !incognito || self.store.pref(PREF_INCOGNITO)
    }

    /// Cierra la lista si es de esta pagina.
    pub fn close_suggest(&mut self) {
        self.suggest = None;
    }

    /// Vacia el portapapeles si toca.
    pub fn tick(&mut self, clipboard: bool) {
        if clipboard && self.copy.tick(&mut System, Instant::now()) {
            self.note("portapapeles vaciado".into());
        }
    }
}

impl App {
    /// El foco del teclado entro o salio de un campo rellenable.
    pub(crate) fn autofill_focus(&mut self, w: usize, t: usize, frame: PageId, doc: DocumentId, field: Option<AutofillField>, origin: Origin) {
        let tab = self.windows[w].tabs[t].id;
        let incog = self.windows[w].incognito;
        let a = &mut self.s.autofill;
        if a.suggest.as_ref().is_some_and(|x| x.tab == tab) {
            a.suggest = None;
            self.windows[w].redraw();
        }
        let Some(field) = field else { return };
        if self.windows[w].active != t || !a.offers_allowed(incog) {
            return;
        }
        let mut items = Vec::new();
        match field.role {
            FieldRole::NewPassword if !incog => items.push(Item::Generate),
            r if r.is_credential() => {
                items.extend(a.store.for_origin(&origin).into_iter().take(MAX_ROWS - 1).map(Item::Credential));
            }
            _ if a.store.pref(PREF_ADDRESSES) => items.extend((0..a.addresses.list.len()).take(MAX_ROWS - 1).map(Item::Address)),
            _ => {}
        }
        if items.is_empty() {
            return;
        }
        items.push(Item::Manage);
        a.note(format!("sugerencias {:?} {}", field.role, items.len()));
        a.suggest = Some(Suggest { tab, frame, doc, field, origin, items });
        self.windows[w].redraw();
    }

    /// Se envio un formulario con contrasena: quiza ofrecer guardarla.
    pub(crate) fn form_submitted(&mut self, w: usize, t: usize, origin: Origin, form: SubmittedForm, incognito: bool) {
        let a = &mut self.s.autofill;
        // En incognito no se guarda nada; tampoco se pregunta.
        if incognito || self.windows[w].incognito || !a.store.pref(PREF_OFFER_SAVE) {
            return;
        }
        let Some(offer) = a.store.offer(&origin, &form) else { return };
        a.note(format!("oferta {} {}", if matches!(offer, Offer::Save { .. }) { "guardar" } else { "actualizar" }, offer.origin()));
        let tab = self.windows[w].tabs[t].id;
        a.bubbles.insert(tab, offer);
        self.windows[w].redraw();
    }

    /// Elige la fila `i` de la lista de sugerencias.
    pub(crate) fn autofill_pick(&mut self, el: &EventLoop, w: usize, i: usize) {
        let Some(sg) = self.s.autofill.suggest.take() else { return };
        self.windows[w].redraw();
        if self.windows[w].tab().id != sg.tab {
            return;
        }
        let Some(item) = sg.items.get(i).cloned() else { return };
        let a = &mut self.s.autofill;
        let values: Vec<(FieldRole, String)> = match item {
            Item::Credential(ci) => {
                let Some(c) = a.store.get(ci).filter(|c| c.origin == sg.origin.serialize()) else { return };
                let pw = if sg.field.role == FieldRole::NewPassword { FieldRole::NewPassword } else { FieldRole::CurrentPassword };
                let v = vec![(FieldRole::Username, c.username.clone()), (pw, c.password.clone())];
                // En incognito no queda rastro: ni siquiera el contador de usos.
                if !self.windows[w].incognito {
                    a.store.used(ci);
                }
                v
            }
            Item::Generate => match generator::generate() {
                Some(p) => vec![(FieldRole::NewPassword, p)],
                None => return,
            },
            Item::Address(ai) => match a.addresses.list.get(ai) {
                Some(ad) => ad.values(),
                None => return,
            },
            Item::Manage => {
                let target = if sg.field.role.is_credential() { crate::app::tab::Internal::Passwords } else { crate::app::tab::Internal::Addresses };
                self.exec(el, w, crate::app::cmd::Cmd::Show(target));
                return;
            }
        };
        let sent = self.s.procs.autofill_fill(sg.frame, sg.doc, sg.field.id, &sg.origin, values);
        self.s.autofill.note(format!("relleno {} {}", if sent { "enviado" } else { "rechazado" }, sg.origin.serialize()));
    }

    /// Boton de la burbuja: 0 guardar o actualizar, 1 nunca, 2 ahora no.
    pub(crate) fn password_bubble(&mut self, w: usize, action: u8) {
        let tab = self.windows[w].tab().id;
        let a = &mut self.s.autofill;
        let Some(offer) = a.bubbles.remove(&tab) else { return };
        match action {
            0 => {
                a.store.accept(&offer);
                a.note(format!("guardada {}", offer.origin()));
            }
            1 => {
                a.store.set_never(offer.origin(), true);
                a.note(format!("nunca {}", offer.origin()));
            }
            _ => {}
        }
        a.save();
        self.windows[w].redraw();
    }

    /// Pide la credencial de Windows si hace falta. En modo de prueba nunca muestra nada.
    fn reauthenticate(&mut self, w: usize) -> bool {
        let a = &mut self.s.autofill;
        if a.reauth_until.is_some_and(|t| Instant::now() < t) {
            return true;
        }
        let ok = if a.test {
            a.test_reauth.unwrap_or(false)
        } else if !rsm_sys::window::auth::available() {
            a.message = Some(s::PW_REAUTH_UNAVAILABLE.into());
            false
        } else {
            let prompt = rsm_sys::window::auth::ReauthPrompt { caption: s::PW_REAUTH_CAPTION.into(), message: s::PW_REAUTH_MESSAGE.into() };
            matches!(prompt.show(Some(&self.windows[w].win)), Ok(rsm_sys::window::auth::Reauth::Verified))
        };
        let a = &mut self.s.autofill;
        if ok {
            a.reauth_until = Some(Instant::now() + REAUTH_VALID);
        } else if a.message.is_none() {
            a.message = Some(s::PW_REAUTH_FAILED.into());
        }
        a.note(format!("identidad {}", if ok { "comprobada" } else { "rechazada" }));
        ok
    }

    /// Exporta a `path` (ya elegido); exige la comprobacion de identidad.
    pub fn export_passwords(&mut self, w: usize, path: &std::path::Path) -> bool {
        // Sin haberlas leido saldria un archivo vacio.
        if (self.s.autofill.store.unread() && self.s.autofill.store.is_empty()) || !self.reauthenticate(w) {
            return false;
        }
        let data = csv::export(self.s.autofill.store.all());
        let ok = rsm_sys::system::write_atomic(path, data.as_bytes()).is_ok();
        let a = &mut self.s.autofill;
        a.export_warning = false;
        a.message = Some(if ok { s::PW_EXPORTED.into() } else { s::PW_FILE_ERROR.into() });
        a.note(format!("exportadas {}", if ok { a.store.len() } else { 0 }));
        ok
    }

    pub fn import_passwords(&mut self, path: &std::path::Path) -> bool {
        let data = std::fs::metadata(path).ok().filter(|m| m.len() <= csv::MAX_IMPORT_BYTES as u64).and_then(|_| std::fs::read(path).ok());
        let a = &mut self.s.autofill;
        if a.store.blocked() {
            return false;
        }
        let r = data.and_then(|d| csv::import(&mut a.store, &d));
        a.message = Some(match &r {
            Some(r) => s::pw_imported(r.added, r.skipped),
            None => s::PW_FILE_ERROR.into(),
        });
        a.note(format!("importadas {}", r.as_ref().map_or(0, |r| r.added)));
        a.save();
        r.is_some()
    }

    pub(crate) fn password_action(&mut self, w: usize, act: PwAction) {
        self.s.autofill.message = None;
        match act {
            PwAction::Reveal(i) => {
                let a = &self.s.autofill;
                if a.revealed.contains(&i) {
                    self.s.autofill.revealed.retain(|x| *x != i);
                } else if i < a.store.len() && self.reauthenticate(w) {
                    self.s.autofill.revealed.push(i);
                }
            }
            PwAction::Copy(i) => {
                if i < self.s.autofill.store.len() && self.reauthenticate(w) {
                    let clip = self.s.clipboard;
                    let a = &mut self.s.autofill;
                    let pw = a.store.get(i).map(|c| c.password.clone()).unwrap_or_default();
                    // Sin portapapeles (modo de prueba) solo se anota.
                    let ok = clip && a.copy.copy(&mut System, &pw, Instant::now());
                    a.message = Some(s::PW_COPIED.into());
                    a.note(format!("copiada {}", if ok { "al portapapeles" } else { "sin portapapeles" }));
                }
            }
            PwAction::Edit(i) => {
                if self.reauthenticate(w)
                    && let Some(c) = self.s.autofill.store.get(i)
                {
                    let ui = &mut self.windows[w].page_ui;
                    ui.form = [&c.username, &c.password]
                        .iter()
                        .map(|v| {
                            // Cursor al final, sin seleccion: lo escrito se anade.
                            let mut e = crate::ui::edit::TextEdit::new(v);
                            e.anchor = e.cursor;
                            e
                        })
                        .collect();
                    ui.form_field = 0;
                    self.s.autofill.editing = Some(EditTarget::Credential(i));
                    self.windows[w].focus = Focus::PageField;
                }
            }
            PwAction::EditField(n) => {
                let ui = &mut self.windows[w].page_ui;
                if n < ui.form.len() {
                    ui.form_field = n;
                    self.windows[w].focus = Focus::PageField;
                }
            }
            PwAction::SaveEdit => {
                let vals: Vec<String> = self.windows[w].page_ui.form.iter().map(|e| e.text.clone()).collect();
                let a = &mut self.s.autofill;
                match a.editing.take() {
                    Some(EditTarget::Credential(i)) if vals.len() == 2 => {
                        if !a.store.edit(i, &vals[0], &vals[1]) {
                            a.message = Some(s::PW_EDIT_DUPLICATE.into());
                            a.editing = Some(EditTarget::Credential(i));
                            self.windows[w].redraw();
                            return;
                        }
                    }
                    Some(EditTarget::Address) if vals.len() == 9 => {
                        let mut ad = Address::default();
                        for (f, v) in ad.fields_mut().into_iter().zip(&vals) {
                            *f = v.chars().filter(|c| !c.is_control()).take(512).collect();
                        }
                        a.addresses.add(ad);
                    }
                    _ => {}
                }
                a.save();
                self.windows[w].page_ui.form.clear();
                self.windows[w].focus = Focus::Content;
            }
            PwAction::CancelEdit => {
                self.s.autofill.editing = None;
                self.windows[w].page_ui.form.clear();
                self.windows[w].focus = Focus::Content;
            }
            PwAction::Delete(i) => {
                let a = &mut self.s.autofill;
                a.store.remove(i);
                a.revealed.clear();
                a.editing = None;
                a.save();
            }
            PwAction::ExportAsk => self.s.autofill.export_warning = !self.s.autofill.export_warning,
            PwAction::Export => {
                if self.s.test {
                    // Los guiones usan `contrasenas exportar <archivo>`: ningun dialogo del sistema.
                    return;
                }
                let filters = [rsm_sys::window::dialog::FileFilter { name: "CSV".into(), patterns: "*.csv".into() }];
                if let Ok(Some(p)) = rsm_sys::window::dialog::save_file(Some(&self.windows[w].win), s::PW_EXPORT, &filters, s::PW_EXPORT_FILE) {
                    self.export_passwords(w, &p);
                }
            }
            PwAction::Import => {
                if self.s.test {
                    return;
                }
                let filters = [rsm_sys::window::dialog::FileFilter { name: "CSV".into(), patterns: "*.csv".into() }];
                if let Ok(v) = rsm_sys::window::dialog::open_files(Some(&self.windows[w].win), s::PW_IMPORT, &filters, false)
                    && let Some(p) = v.first()
                {
                    self.import_passwords(p);
                }
            }
            PwAction::RemoveNever(o) => {
                self.s.autofill.store.set_never(&o, false);
                self.s.autofill.save();
            }
            PwAction::Pref(bit) => {
                let st = &mut self.s.autofill.store;
                st.set_pref(bit, !st.pref(bit));
                self.s.autofill.save();
            }
            PwAction::AddAddress => {
                let ui = &mut self.windows[w].page_ui;
                ui.form = (0..9).map(|_| crate::ui::edit::TextEdit::new("")).collect();
                ui.form_field = 0;
                self.s.autofill.editing = Some(EditTarget::Address);
                self.windows[w].focus = Focus::PageField;
            }
            PwAction::RemoveAddress(i) => {
                self.s.autofill.addresses.remove(i);
                self.s.autofill.save();
            }
        }
        for win in &mut self.windows {
            win.redraw();
        }
    }
}

fn row_label(sh: &Shared, it: &Item) -> (String, String, Icon) {
    let a = &sh.autofill;
    match it {
        Item::Credential(i) => {
            let c = a.store.get(*i);
            let user = c.map(|c| c.username.clone()).filter(|u| !u.is_empty()).unwrap_or_else(|| s::PW_NO_USERNAME.into());
            (user, "\u{2022}".repeat(10), Icon::Lock)
        }
        Item::Generate => (s::PW_SUGGEST.into(), s::PW_SUGGEST_DETAIL.into(), Icon::Lock),
        Item::Address(i) => {
            let ad = a.addresses.list.get(*i);
            (ad.map(|x| x.name.clone()).unwrap_or_default(), ad.map(Address::summary).unwrap_or_default(), Icon::Home)
        }
        Item::Manage => (
            if a.suggest.as_ref().is_some_and(|x| x.field.role.is_credential()) { s::PW_MANAGE } else { s::PW_MANAGE_ADDRESSES }.into(),
            String::new(),
            Icon::Settings,
        ),
    }
}

fn button(p: &mut Painter<Hit>, w: &BrowserWindow, t: &Theme, r: Rect, label: &str, h: Hit, primary: bool) {
    let hot = w.hover == Some(h);
    if primary {
        p.rrect(r, r.h / 2.0, t.accent);
        if hot {
            p.rrect(r, r.h / 2.0, t.button_hover);
        }
        p.text_in(label, r, 13.0, t.on_accent, true, Align::Center);
    } else {
        p.stroke_rrect(r, r.h / 2.0, 1.0, t.separator);
        if hot {
            p.rrect(r, r.h / 2.0, t.button_hover);
        }
        p.text_in(label, r, 13.0, t.accent, true, Align::Center);
    }
    p.hit(r, h);
}

/// Lista de sugerencias y burbuja de la pestana activa, encima del contenido.
pub fn paint(w: &BrowserWindow, p: &mut Painter<Hit>, sh: &Shared, t: &Theme, c: Rect) {
    let tab = w.tab();
    let a = &sh.autofill;
    if let Some(sg) = a.suggest.as_ref().filter(|x| x.tab == tab.id) {
        let f = sg.field.rect;
        let sc = w.scale.max(0.1);
        let (fx, fy, fh) = (c.x + f.x as f32 / sc, c.y + f.y as f32 / sc, f.height as f32 / sc);
        let rh = 44.0;
        let width = (f.width as f32 / sc).clamp(260.0, 420.0);
        let h = sg.items.len() as f32 * rh + 8.0;
        let below = fy + fh + 2.0;
        let y = if below + h > c.bottom() && fy - h - 2.0 > c.y { fy - h - 2.0 } else { below };
        let r = Rect::new(fx.clamp(c.x, (c.right() - width).max(c.x)), y, width, h);
        p.shadow(r, 8.0, 14.0, t.shadow);
        p.rrect(r, 8.0, t.menu);
        p.hit(r, Hit::Overlay);
        for (i, it) in sg.items.iter().enumerate() {
            let row = Rect::new(r.x, r.y + 4.0 + i as f32 * rh, r.w, rh);
            if *it == Item::Manage {
                p.rect(Rect::new(row.x, row.y, row.w, 1.0), t.separator);
            }
            if w.hover == Some(Hit::Autofill(i)) {
                p.rect(row, t.menu_hover);
            }
            let (main, detail, icon) = row_label(sh, it);
            p.icon(icon, Rect::new(row.x + 14.0, row.y + 13.0, 18.0, 18.0), t.icon);
            if detail.is_empty() {
                p.text_in(&main, Rect::new(row.x + 44.0, row.y, row.w - 56.0, rh), 13.0, t.text, false, Align::Left);
            } else {
                p.text_in(&main, Rect::new(row.x + 44.0, row.y + 4.0, row.w - 56.0, 20.0), 13.0, t.text, false, Align::Left);
                p.text_in(&detail, Rect::new(row.x + 44.0, row.y + 22.0, row.w - 56.0, 18.0), 11.0, t.text_dim, false, Align::Left);
            }
            p.hit(row, Hit::Autofill(i));
        }
    }
    if let Some(offer) = a.bubbles.get(&tab.id) {
        let o = w.layout.omnibox;
        let bw = 360.0f32.min(c.w - 16.0);
        let fonts = p.fonts;
        let fits = |l: &str| fonts.measure(l, 12.0, false) <= bw - 40.0;
        let site = origin::lines(&crate::passwords::store::display_origin(offer.origin()), str::to_string, fits);
        let extra = 18.0 * (site.len() - 1) as f32;
        let r = Rect::new((o.right() - bw).max(c.x + 8.0), o.bottom() + 6.0, bw, 196.0 + extra);
        p.shadow(r, 10.0, 18.0, t.shadow);
        p.rrect(r, 10.0, t.menu);
        p.hit(r, Hit::Overlay);
        let update = matches!(offer, Offer::Update { .. });
        p.icon(Icon::Lock, Rect::new(r.x + 20.0, r.y + 18.0, 20.0, 20.0), t.accent);
        p.text_in(
            if update { s::PW_UPDATE_TITLE } else { s::PW_SAVE_TITLE },
            Rect::new(r.x + 50.0, r.y + 14.0, r.w - 70.0, 28.0),
            15.0,
            t.text,
            true,
            Align::Left,
        );
        let user = if offer.username().is_empty() { s::PW_NO_USERNAME } else { offer.username() };
        for (i, line) in site.iter().enumerate() {
            p.text_in(line, Rect::new(r.x + 20.0, r.y + 52.0 + i as f32 * 18.0, r.w - 40.0, 20.0), 12.0, t.text_dim, false, Align::Left);
        }
        let field = Rect::new(r.x + 20.0, r.y + 76.0 + extra, r.w - 40.0, 30.0);
        p.stroke_rrect(field, 6.0, 1.0, t.separator);
        p.text_in(user, Rect::new(field.x + 10.0, field.y, field.w * 0.5, field.h), 13.0, t.text, false, Align::Left);
        p.text_in(&"\u{2022}".repeat(10), Rect::new(field.x + field.w * 0.55, field.y, field.w * 0.45 - 10.0, field.h), 13.0, t.text, false, Align::Left);
        let by = r.bottom() - 50.0;
        button(p, w, t, Rect::new(r.right() - 20.0 - 104.0, by, 104.0, 34.0), if update { s::PW_UPDATE } else { s::PW_SAVE }, Hit::PwBubble(0), true);
        if update {
            button(p, w, t, Rect::new(r.right() - 20.0 - 214.0, by, 100.0, 34.0), s::PW_NOT_NOW, Hit::PwBubble(2), false);
        } else {
            button(p, w, t, Rect::new(r.right() - 20.0 - 204.0, by, 90.0, 34.0), s::PW_NEVER, Hit::PwBubble(1), false);
            button(p, w, t, Rect::new(r.right() - 20.0 - 304.0, by, 90.0, 34.0), s::PW_NOT_NOW, Hit::PwBubble(2), false);
        }
    }
}
