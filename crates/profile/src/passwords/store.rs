//! Almacen de contrasenas: solo en el proceso navegador y, en disco, cifrado con DPAPI (la clave
//! del usuario de Windows) dentro del perfil. Las credenciales son de un origen exacto
//! (esquema, host y puerto), como en Chrome: una de `https://a.example` no vale en
//! `https://b.a.example` ni en `http://a.example`.

use crate::pending::{self, Backoff, Notes};
use crate::profile;
use rsm_protocol::autofill::{FormKind, MAX_VALUE, SubmittedForm};
use rsm_protocol::wire::{Reader, Wire, Writer};
use rsm_protocol::wire_struct;
use rsm_sys::replace::Stored;
use rsm_url::Origin;
use std::path::{Path, PathBuf};

/// Credenciales guardadas como maximo.
pub const MAX_CREDENTIALS: usize = 10_000;
/// Sitios marcados como «nunca» como maximo.
pub const MAX_NEVER: usize = 10_000;
const FILE: &str = "contrasenas.bin";
/// Ofrecer guardar contrasenas (encendido por defecto).
pub const PREF_OFFER_SAVE: u32 = 1;
/// Autorrelleno de direcciones (apagado por defecto).
pub const PREF_ADDRESSES: u32 = 2;
/// Ofrecer lo guardado en incognito (apagado por defecto).
pub const PREF_INCOGNITO: u32 = 4;
pub const DEFAULT_PREFS: u32 = PREF_OFFER_SAVE;
const ENTROPY: &[u8] = b"rsmium-contrasenas-v1";

wire_struct! {
    pub struct Credential {
        /// Origen serializado (`https://example.org`).
        pub origin: String,
        pub username: String,
        pub password: String,
        pub created: i64,
        pub last_used: i64,
        pub times_used: u32,
    }
}

struct Saved {
    credentials: Vec<Credential>,
    never: Vec<String>,
    prefs: u32,
}

/// Lo que se ofrece tras enviar un formulario.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Offer {
    /// Guardar una credencial nueva.
    Save { origin: String, username: String, password: String },
    /// Cambiar la contrasena de una guardada.
    Update { origin: String, username: String, password: String },
}

impl Offer {
    pub fn origin(&self) -> &str {
        match self {
            Offer::Save { origin, .. } | Offer::Update { origin, .. } => origin,
        }
    }
    pub fn username(&self) -> &str {
        match self {
            Offer::Save { username, .. } | Offer::Update { username, .. } => username,
        }
    }
}

fn clean(s: &str) -> String {
    let s: String = s.chars().filter(|c| !c.is_control()).collect();
    if s.len() <= MAX_VALUE {
        return s;
    }
    let mut end = MAX_VALUE;
    while !s.is_char_boundary(end) {
        end -= 1;
    }
    s[..end].to_string()
}

pub struct PasswordStore {
    entries: Vec<Credential>,
    never: Vec<String>,
    dir: Option<PathBuf>,
    /// Bits `PREF_*`.
    pub prefs: u32,
    pub dirty: bool,
    /// Con `Some`, lo guardado esta y no se ha podido leer: no se ofrece nada ni se escribe encima.
    unread: Option<Notes>,
    retry: Backoff,
}

impl Default for PasswordStore {
    fn default() -> PasswordStore {
        PasswordStore { entries: Vec::new(), never: Vec::new(), dir: None, prefs: DEFAULT_PREFS, dirty: false, unread: None, retry: Backoff::default() }
    }
}

impl PasswordStore {
    /// Sin disco (pruebas).
    pub fn memory() -> PasswordStore {
        PasswordStore::default()
    }

    pub fn pref(&self, bit: u32) -> bool {
        self.prefs & bit != 0
    }

    /// Lo guardado no se ha podido leer (todavia).
    pub fn unread(&self) -> bool {
        self.unread.is_some()
    }

    pub fn set_pref(&mut self, bit: u32, on: bool) {
        self.prefs = if on { self.prefs | bit } else { self.prefs & !bit };
        self.dirty = true;
    }

    /// Lee el almacen del perfil; si falta, empieza vacio; si esta danado, lo aparta.
    pub fn open(dir: Option<&Path>) -> PasswordStore {
        let mut s = PasswordStore { dir: dir.map(Path::to_path_buf), ..PasswordStore::default() };
        s.read(true);
        s
    }

    /// Lee lo guardado (`patient`: esperando a quien lo tenga); lo que se mando borrar entero no se
    /// lee, se borra.
    fn read(&mut self, patient: bool) {
        let Some(path) = self.dir.as_ref().map(|d| d.join(FILE)) else { return };
        let mut notes = self.unread.take().unwrap_or_else(|| Notes::open(&path));
        if !notes.ready(patient) {
            self.unread = Some(notes);
            return;
        }
        if notes.all() {
            if notes.erase(&path) {
                notes.done();
            } else {
                self.unread = Some(notes);
            }
            return;
        }
        let read = if patient { profile::read_file } else { profile::read_file_now };
        let damaged = match read(&path, Some(ENTROPY)) {
            Stored::Unread => {
                self.unread = Some(notes);
                return;
            }
            Stored::Value(data) => match read_saved(&mut Reader::new(&data)) {
                Ok(saved) => {
                    self.entries = saved.credentials;
                    self.never = saved.never;
                    self.prefs = saved.prefs;
                    self.entries.truncate(MAX_CREDENTIALS);
                    false
                }
                Err(_) => true,
            },
            Stored::Damaged => true,
            Stored::Missing => false,
        };
        if damaged && !pending::set_aside(&path) {
            self.unread = Some(notes);
        }
    }

    /// Escribe si hubo cambios. Sin haber leido lo que habia, vuelve a intentarlo.
    pub fn save(&mut self) {
        if self.unread.is_some() {
            if self.retry.ready() {
                self.read(false);
            }
            return;
        }
        if !self.dirty {
            return;
        }
        let Some(d) = self.dir.clone() else {
            self.dirty = false;
            return;
        };
        let mut w = Writer::new();
        write_saved(&mut w, &self.entries, &self.never, self.prefs);
        if std::fs::create_dir_all(&d).is_ok() && profile::save_file(&d.join(FILE), Some(ENTROPY), &w.buf).is_ok() {
            self.dirty = false;
        }
    }

    pub fn all(&self) -> &[Credential] {
        &self.entries
    }

    pub fn len(&self) -> usize {
        self.entries.len()
    }

    pub fn is_empty(&self) -> bool {
        self.entries.is_empty()
    }

    pub fn get(&self, i: usize) -> Option<&Credential> {
        self.entries.get(i)
    }

    /// Indices de las credenciales de un origen exacto, las mas usadas primero.
    pub fn for_origin(&self, origin: &Origin) -> Vec<usize> {
        if origin.is_opaque() {
            return Vec::new();
        }
        let o = origin.serialize();
        let mut v: Vec<usize> = (0..self.entries.len()).filter(|&i| self.entries[i].origin == o).collect();
        v.sort_by(|a, b| {
            let (x, y) = (&self.entries[*a], &self.entries[*b]);
            y.times_used.cmp(&x.times_used).then(y.last_used.cmp(&x.last_used)).then(x.username.cmp(&y.username))
        });
        v
    }

    /// Indices cuyo sitio o usuario contiene `query` (sin distinguir mayusculas), por sitio.
    pub fn search(&self, query: &str) -> Vec<usize> {
        let q = query.trim().to_lowercase();
        let mut v: Vec<usize> = (0..self.entries.len())
            .filter(|&i| q.is_empty() || self.entries[i].origin.to_lowercase().contains(&q) || self.entries[i].username.to_lowercase().contains(&q))
            .collect();
        v.sort_by(|a, b| {
            let (x, y) = (&self.entries[*a], &self.entries[*b]);
            display_origin(&x.origin).cmp(&display_origin(&y.origin)).then(x.username.cmp(&y.username))
        });
        v
    }

    pub fn is_never(&self, origin: &str) -> bool {
        self.never.iter().any(|o| o == origin)
    }

    pub fn never_list(&self) -> &[String] {
        &self.never
    }

    pub fn set_never(&mut self, origin: &str, never: bool) {
        self.never.retain(|o| o != origin);
        if never && self.never.len() < MAX_NEVER {
            self.never.push(origin.to_string());
        }
        self.dirty = true;
    }

    /// Que ofrecer al enviarse `form` en `origin`. `None` si no hay nada que hacer (ya
    /// guardada igual, el sitio esta en «nunca» o el origen no es valido).
    pub fn offer(&self, origin: &Origin, form: &SubmittedForm) -> Option<Offer> {
        // Sin saber lo que hay no se puede decir que una sea nueva.
        if self.unread.is_some() || origin.is_opaque() || !form.is_valid() {
            return None;
        }
        let o = origin.serialize();
        if self.is_never(&o) {
            return None;
        }
        let user = clean(form.username.trim());
        let pass = clean(&form.password);
        let mine: Vec<&Credential> = self.entries.iter().filter(|c| c.origin == o).collect();
        let found = match form.kind {
            FormKind::Change if user.is_empty() => mine.iter().find(|c| !form.old_password.is_empty() && c.password == form.old_password).copied(),
            _ => mine.iter().find(|c| c.username == user).copied(),
        };
        match found {
            Some(c) if c.password == pass => None,
            Some(c) => Some(Offer::Update { origin: o, username: c.username.clone(), password: pass }),
            // Sin usuario, una contrasena ya guardada para el sitio no se repite.
            None if user.is_empty() && mine.iter().any(|c| c.password == pass) => None,
            None => Some(Offer::Save { origin: o, username: user, password: pass }),
        }
    }

    /// Aplica una oferta aceptada.
    pub fn accept(&mut self, offer: &Offer) {
        let now = profile::now();
        match offer {
            Offer::Save { origin, username, password } | Offer::Update { origin, username, password } => {
                if let Some(c) = self.entries.iter_mut().find(|c| c.origin == *origin && c.username == *username) {
                    c.password = password.clone();
                    c.last_used = now;
                } else if self.entries.len() < MAX_CREDENTIALS {
                    self.entries.push(Credential {
                        origin: origin.clone(),
                        username: username.clone(),
                        password: password.clone(),
                        created: now,
                        last_used: now,
                        times_used: 0,
                    });
                }
            }
        }
        self.never.retain(|o| o != offer.origin());
        self.dirty = true;
    }

    /// Anota que se uso una credencial para rellenar.
    pub fn used(&mut self, i: usize) {
        if let Some(c) = self.entries.get_mut(i) {
            c.times_used = c.times_used.saturating_add(1);
            c.last_used = profile::now();
            self.dirty = true;
        }
    }

    /// Cambia usuario y contrasena. `false` si ya hay otra con ese usuario en el sitio.
    pub fn edit(&mut self, i: usize, username: &str, password: &str) -> bool {
        let (u, p) = (clean(username.trim()), clean(password));
        let Some(origin) = self.entries.get(i).map(|c| c.origin.clone()) else { return false };
        if p.is_empty() || self.entries.iter().enumerate().any(|(j, c)| j != i && c.origin == origin && c.username == u) {
            return false;
        }
        let c = &mut self.entries[i];
        c.username = u;
        c.password = p;
        self.dirty = true;
        true
    }

    pub fn remove(&mut self, i: usize) -> Option<Credential> {
        (i < self.entries.len()).then(|| {
            self.purge();
            self.dirty = true;
            self.entries.remove(i)
        })
    }

    /// Anade o actualiza (importacion). `false` si no cabe o no es valida.
    pub fn upsert(&mut self, origin: &Origin, username: &str, password: &str) -> bool {
        if self.unread.is_some() || origin.is_opaque() || password.is_empty() || password.len() > MAX_VALUE || username.len() > MAX_VALUE {
            return false;
        }
        let offer = Offer::Save { origin: origin.serialize(), username: clean(username.trim()), password: clean(password) };
        if self.entries.len() >= MAX_CREDENTIALS && !self.entries.iter().any(|c| c.origin == offer.origin() && c.username == offer.username()) {
            return false;
        }
        let never = self.never.clone();
        self.accept(&offer);
        self.never = never;
        true
    }

    /// Lo apartado puede tener lo que se esta borrando.
    fn purge(&self) {
        if let Some(d) = &self.dir {
            rsm_sys::replace::purge(&d.join(FILE));
        }
    }

    /// Borra todo (borrar datos de navegacion con contrasenas), tambien lo que no se ha leido.
    pub fn clear(&mut self) {
        self.purge();
        if let Some(d) = &self.dir
            && let Some(mut notes) = self.unread.take()
        {
            if notes.erase(&d.join(FILE)) {
                notes.done();
            } else {
                self.unread = Some(notes);
            }
        }
        self.entries.clear();
        self.never.clear();
        self.dirty = true;
    }
}

/// Sitio tal como se muestra: el host sin `https://`.
pub fn display_origin(origin: &str) -> String {
    origin.strip_prefix("https://").unwrap_or(origin).to_string()
}

fn write_saved(w: &mut Writer, entries: &[Credential], never: &[String], prefs: u32) {
    // Por trozos: las listas del cable tienen un maximo por lista.
    let chunks: Vec<&[Credential]> = entries.chunks(rsm_protocol::wire::MAX_LIST).collect();
    w.u32(chunks.len() as u32);
    for c in chunks {
        c.to_vec().put(w);
    }
    let chunks: Vec<&[String]> = never.chunks(rsm_protocol::wire::MAX_LIST).collect();
    w.u32(chunks.len() as u32);
    for c in chunks {
        c.to_vec().put(w);
    }
    w.u32(prefs);
}

fn read_saved(r: &mut Reader<'_>) -> Result<Saved, rsm_protocol::DecodeError> {
    let mut credentials = Vec::new();
    let n = r.u32()? as usize;
    for _ in 0..n.min(MAX_CREDENTIALS / rsm_protocol::wire::MAX_LIST + 1) {
        credentials.append(&mut Vec::<Credential>::get(r)?);
    }
    let mut never = Vec::new();
    let n = r.u32()? as usize;
    for _ in 0..n.min(MAX_NEVER / rsm_protocol::wire::MAX_LIST + 1) {
        never.append(&mut Vec::<String>::get(r)?);
    }
    let prefs = r.u32()?;
    r.finish()?;
    Ok(Saved { credentials, never, prefs })
}

#[cfg(test)]
mod tests {
    use super::*;
    use rsm_url::Url;

    fn origin(u: &str) -> Origin {
        Url::parse(u).unwrap().origin()
    }

    fn form(kind: FormKind, user: &str, pass: &str, old: &str) -> SubmittedForm {
        SubmittedForm { kind, username: user.into(), password: pass.into(), old_password: old.into() }
    }

    #[test]
    fn save_update_and_never() {
        let mut s = PasswordStore::memory();
        let o = origin("https://example.org/login");
        let offer = s.offer(&o, &form(FormKind::Login, "ana", "uno", "")).unwrap();
        assert_eq!(offer, Offer::Save { origin: "https://example.org".into(), username: "ana".into(), password: "uno".into() });
        s.accept(&offer);
        // La misma: nada que ofrecer.
        assert_eq!(s.offer(&o, &form(FormKind::Login, "ana", "uno", "")), None);
        // Otra contrasena: actualizar.
        let up = s.offer(&o, &form(FormKind::Login, "ana", "dos", "")).unwrap();
        assert!(matches!(up, Offer::Update { .. }));
        s.accept(&up);
        assert_eq!(s.all()[0].password, "dos");
        assert_eq!(s.len(), 1);
        // Cambio de contrasena sin usuario: se encuentra por la anterior.
        let ch = s.offer(&o, &form(FormKind::Change, "", "tres", "dos")).unwrap();
        assert_eq!(ch, Offer::Update { origin: "https://example.org".into(), username: "ana".into(), password: "tres".into() });
        // Nunca para este sitio.
        s.set_never("https://example.org", true);
        assert_eq!(s.offer(&o, &form(FormKind::Login, "luis", "x", "")), None);
        // Origen exacto: otro esquema, subdominio o puerto son otros sitios.
        assert!(s.for_origin(&origin("http://example.org/")).is_empty());
        assert!(s.for_origin(&origin("https://www.example.org/")).is_empty());
        assert!(s.for_origin(&origin("https://example.org:8443/")).is_empty());
        assert_eq!(s.for_origin(&origin("https://example.org/otra")).len(), 1);
        assert!(s.offer(&Origin::new_opaque(), &form(FormKind::Login, "a", "b", "")).is_none());
    }

    #[test]
    fn edit_remove_and_search() {
        let mut s = PasswordStore::memory();
        s.upsert(&origin("https://b.example/"), "zoe", "1");
        s.upsert(&origin("https://a.example/"), "ana", "2");
        s.upsert(&origin("https://a.example/"), "luis", "3");
        assert_eq!(s.search("").iter().map(|&i| s.get(i).unwrap().username.as_str()).collect::<Vec<_>>(), ["ana", "luis", "zoe"]);
        assert_eq!(s.search("ZO").len(), 1);
        let i = s.search("luis")[0];
        assert!(!s.edit(i, "ana", "x"), "usuario repetido en el sitio");
        assert!(!s.edit(i, "luis", ""), "sin contrasena");
        assert!(s.edit(i, "luisa", "nueva"));
        assert_eq!(s.get(i).unwrap().username, "luisa");
        s.remove(i);
        assert_eq!(s.len(), 2);
    }

    /// Con el archivo tomado no se ofrece nada ni se escribe encima; en cuanto se puede, vuelve.
    #[cfg(windows)]
    #[test]
    fn sin_poder_leer_no_se_pisa_y_se_reintenta() {
        use std::os::windows::fs::OpenOptionsExt;
        let d = std::env::temp_dir().join(format!("rsm-contrasenas-tomado-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mut s = PasswordStore::open(Some(&d));
        s.upsert(&origin("https://example.org/"), "ana", "uno");
        s.save();
        let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(d.join(FILE)).unwrap();
        let mut s = PasswordStore::open(Some(&d));
        assert!(s.unread() && s.is_empty());
        assert_eq!(s.offer(&origin("https://example.org/"), &form(FormKind::Login, "ana", "dos", "")), None);
        assert!(!s.upsert(&origin("https://otra.example/"), "luis", "x"));
        s.set_never("https://nunca.example", true);
        drop(held);
        s.save();
        assert!(!s.unread());
        assert_eq!((s.len(), s.all()[0].password.as_str()), (1, "uno"));
        assert!(!s.is_never("https://nunca.example"), "vale lo del disco");
        // «Borrar todo» se cumple sin haberlo leido.
        let held = std::fs::OpenOptions::new().read(true).share_mode(4).open(d.join(FILE)).unwrap();
        let mut s = PasswordStore::open(Some(&d));
        assert!(s.unread());
        s.clear();
        assert!(!s.unread());
        s.save();
        drop(held);
        assert!(PasswordStore::open(Some(&d)).is_empty());
        let _ = std::fs::remove_dir_all(&d);
    }

    /// «Borrar todo» sin leerlas y sin que se dejen borrar: el reintento borra en vez de leer,
    /// tambien tras reiniciar.
    #[cfg(windows)]
    #[test]
    fn borrar_todo_que_no_se_deja_se_cumple_despues() {
        use std::os::windows::fs::OpenOptionsExt;
        for reinicia in [false, true] {
            let d = std::env::temp_dir().join(format!("rsm-contrasenas-borrar-{reinicia}-{}", std::process::id()));
            let _ = std::fs::remove_dir_all(&d);
            let mut s = PasswordStore::open(Some(&d));
            s.upsert(&origin("https://example.org/"), "ana", "uno");
            s.save();
            let held = std::fs::OpenOptions::new().read(true).share_mode(0).open(d.join(FILE)).unwrap();
            let mut s = PasswordStore::open(Some(&d));
            // Con una carpeta donde iria la marca de borrado, tampoco se puede dejar.
            let aside = d.join(format!("{FILE}.nuevo"));
            std::fs::create_dir(&aside).unwrap();
            s.clear();
            assert!(s.unread(), "no se ha podido borrar");
            drop(held);
            std::fs::remove_dir(&aside).unwrap();
            if reinicia {
                s = PasswordStore::open(Some(&d));
            } else {
                s.save();
            }
            assert!(!s.unread() && s.is_empty(), "han vuelto (reinicia: {reinicia})");
            s.save();
            assert!(PasswordStore::open(Some(&d)).is_empty());
            let _ = std::fs::remove_dir_all(&d);
        }
    }

    #[test]
    fn encrypted_on_disk() {
        let d = std::env::temp_dir().join(format!("rsm-contrasenas-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mut s = PasswordStore::open(Some(&d));
        s.upsert(&origin("https://example.org/"), "ana", "SECRETO-123");
        s.set_never("https://nunca.example", true);
        s.set_pref(PREF_ADDRESSES, true);
        s.save();
        let raw = std::fs::read(d.join(FILE)).unwrap();
        assert!(!raw.windows(11).any(|w| w == b"SECRETO-123"));
        assert!(!raw.windows(7).any(|w| w == b"example"));
        let t = PasswordStore::open(Some(&d));
        assert_eq!(t.all()[0].password, "SECRETO-123");
        assert!(t.is_never("https://nunca.example"));
        assert!(t.pref(PREF_ADDRESSES) && t.pref(PREF_OFFER_SAVE) && !t.pref(PREF_INCOGNITO));
        // Archivo danado: empieza vacio, sin fallar, y lo que habia queda aparte.
        std::fs::write(d.join(FILE), b"basura").unwrap();
        assert!(PasswordStore::open(Some(&d)).is_empty() && !d.join(FILE).exists());
        assert_eq!(std::fs::read(d.join("contrasenas.bin.apartado")).unwrap(), b"basura");
        let _ = std::fs::remove_dir_all(&d);
    }
}
