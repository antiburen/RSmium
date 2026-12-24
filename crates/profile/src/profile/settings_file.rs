//! Los ajustes en disco: `ajustes.bin` y su copia, `ajustes-copia.bin`, los dos con un numero que
//! sube en cada escritura. La copia se escribe antes que el principal (o se quita; si ni eso, el
//! principal no se toca), asi que nunca es mas vieja que el: si al arrancar el principal no se
//! puede leer, valen los suyos, y al leerlo se junta con lo de la sesion. Si tampoco se lee la
//! copia no se sabe que habia ([`Profile::settings_unread`]).

use super::reread::{Recovered, ResetSites, SITES, apply_notes, read_state};
use super::*;

pub(super) const F_SETTINGS_COPY: &str = "ajustes-copia.bin";

/// Donde va el numero de escritura, entre los permisos: un navegador anterior lo conserva sin
/// entenderlo. En memoria no esta.
const GENERATION_KEY: &str = "sistema:ajustes-escritura";

/// Lo que se sabe de los dos archivos.
#[derive(Default)]
pub(super) struct SettingsFile {
    /// El mayor numero leido o escrito.
    generation: u32,
    /// La copia no dice lo que el principal: se reescribe en el proximo guardado.
    copy_due: bool,
}

impl SettingsFile {
    pub(super) fn copy_due(&self) -> bool {
        self.copy_due
    }
}

fn encode_settings(settings: &Settings, generation: u32) -> Vec<u8> {
    let mut saved = settings.clone();
    saved.permissions.push((GENERATION_KEY.into(), generation));
    encode(&saved)
}

fn decode_settings(data: &[u8]) -> Option<(Settings, u32)> {
    let mut settings = decode::<Settings>(data).ok()?;
    let generation = settings.permissions.iter().find(|(k, _)| k == GENERATION_KEY).map_or(0, |e| e.1);
    settings.permissions.retain(|(k, _)| k != GENERATION_KEY);
    Some((settings, generation))
}

/// Los ajustes guardados en el perfil de `dir`, sin tocar nada de el.
pub fn saved_settings(dir: &Path) -> Settings {
    let read = |name| load_file(&dir.join(name), None).and_then(|d| decode_settings(&d));
    // Con el mismo numero gana el principal, que va el ultimo.
    [read(F_SETTINGS_COPY), read(F_SETTINGS)].into_iter().flatten().max_by_key(|s| s.1).map(|s| s.0).unwrap_or_default()
}

/// Las claves que guardan un valor, no una decision por tipo: se cambian enteras.
fn holds_value(key: &str) -> bool {
    ["sistema:", "medios:", "pdf:"].iter().any(|p| key.starts_with(p))
}

/// Lo que `session` cambio respecto a `base`, de donde partio, sobre `disk`.
fn overlay(base: &Settings, session: &Settings, disk: &mut Settings) {
    macro_rules! changed {
        ($($field:ident),*) => {$(if session.$field != base.$field { disk.$field.clone_from(&session.$field); })*};
    }
    changed!(theme, show_bookmarks_bar, show_home_button, search_engine, custom_search, startup, ask_download_location, download_dir);
    for (host, _) in &base.zoom_levels {
        if !session.zoom_levels.iter().any(|(h, _)| h == host) {
            disk.set_zoom(host, 1.0);
        }
    }
    for zoom in session.zoom_levels.iter().filter(|z| !base.zoom_levels.contains(z)) {
        disk.set_zoom(&zoom.0, zoom.1);
    }
    for (key, value) in &base.permissions {
        let value_key = holds_value(key);
        // Quitado en esta sesion.
        if !session.permissions.iter().any(|(k, v)| k == key && (value_key || v >> 1 == value >> 1)) {
            disk.permissions.retain(|(k, v)| k != key || !(value_key || v >> 1 == value >> 1));
        }
    }
    for entry in session.permissions.iter().filter(|e| !base.permissions.contains(e)) {
        let (key, value) = (&entry.0, entry.1);
        if holds_value(key) {
            disk.permissions.retain(|(k, _)| k != key);
            disk.permissions.push(entry.clone());
        } else {
            disk.set_permission(key, value >> 1, Some(value & 1 == 1));
        }
    }
}

impl Profile {
    /// Los ajustes guardados estan y no se han podido leer, ni ellos ni su copia: no se sabe que
    /// habia restringido el usuario.
    pub fn settings_unread(&self) -> bool {
        self.unread.settings.is_some() && self.unread.base.is_none()
    }

    /// Pone los ajustes guardados en `disk`, con lo que esta sesion cambio desde `base`.
    fn use_saved(&mut self, base: &Settings, mut disk: Settings) {
        overlay(base, &self.settings, &mut disk);
        self.settings = disk;
    }

    pub(super) fn read_settings(&mut self, dir: &Path, got: &mut Recovered) {
        let Some(mut notes) = self.unread.settings.take() else { return };
        let reset = self.unread.reset;
        let patient = self.unread.patient;
        if !notes.ready(patient) || (reset.is_none() && notes.list().iter().any(|n| n.kind == SITES)) {
            self.unread.settings = Some(notes);
            return;
        }
        // Los ajustes no van cifrados: lo que dice si uno vale es poder leerlo entero.
        let read = |name: &str| read_state(&dir.join(name), None, patient, decode_settings);
        let (main, copy) = (read(F_SETTINGS), read(F_SETTINGS_COPY));
        let Some(main) = main else {
            // El principal esta tomado: mientras, los de la copia.
            if self.unread.base.is_none()
                && let Some(Some((mut saved, generation))) = copy
            {
                self.settings_file.generation = generation;
                apply_notes(&mut saved, &notes, reset);
                self.use_saved(&Settings::default(), saved.clone());
                self.unread.base = Some(saved);
                got.settings = true;
            }
            self.unread.settings = Some(notes);
            return;
        };
        let stored = match (main, copy) {
            // La copia se escribio y el principal no llego a escribirse.
            (Some(main), Some(Some(copy))) if copy.1 > main.1 => {
                self.dirty_settings = true;
                Some(copy)
            }
            (Some(main), copy) => {
                self.settings_file.copy_due = copy.flatten().as_ref() != Some(&main);
                Some(main)
            }
            // El principal falta o estaba danado.
            (None, Some(Some(copy))) => {
                self.dirty_settings = true;
                Some(copy)
            }
            // No queda ninguno: se guarda lo que se hubiera tomado de la copia.
            (None, copy) if copy.is_some() || self.unread.base.is_some() => {
                self.dirty_settings |= self.unread.base.is_some();
                None
            }
            (None, _) => {
                self.unread.settings = Some(notes);
                return;
            }
        };
        let base = self.unread.base.take().unwrap_or_default();
        if let Some((mut saved, generation)) = stored {
            self.settings_file.generation = self.settings_file.generation.max(generation);
            apply_notes(&mut saved, &notes, reset);
            self.dirty_settings |= !notes.list().is_empty();
            self.use_saved(&base, saved);
            got.settings = true;
        }
        notes.done();
    }

    /// Escribe los ajustes si han cambiado o la copia no esta al dia.
    pub(super) fn write_settings(&mut self, dir: &Path) {
        if self.unread.settings.is_some() || !(self.dirty_settings || self.settings_file.copy_due) {
            return;
        }
        let generation = self.settings_file.generation.saturating_add(u32::from(self.dirty_settings));
        let data = encode_settings(&self.settings, generation);
        let copy = dir.join(F_SETTINGS_COPY);
        let copied = save_file(&copy, None, &data).is_ok();
        if !copied && rsm_sys::replace::remove(&copy).is_err() {
            // Quedaria una copia vieja al lado de un principal nuevo: se intenta mas tarde.
            return;
        }
        self.settings_file = SettingsFile { generation, copy_due: !copied };
        if self.dirty_settings && save_file(&dir.join(F_SETTINGS), None, &data).is_ok() {
            self.dirty_settings = false;
        }
    }

    /// Cumple en disco y en el acto `edit`, un borrado. Con el principal ya leido se escriben los
    /// dos, con un numero nuevo: si no, al mismo numero ganaria el principal, que aun lo tiene. Sin
    /// leerlo solo se toca la copia (o se quita), sin subirle el numero: el principal puede ser mas
    /// nuevo que ella, y para el quedan las notas.
    fn scrub_settings_copy(&mut self, edit: impl Fn(&mut Settings)) {
        // Lo que se esta usando de la copia: asi lo que se vuelva a conceder cuenta como nuevo.
        if let Some(base) = &mut self.unread.base {
            edit(base);
        }
        let Some(dir) = self.dir.clone() else { return };
        let path = dir.join(F_SETTINGS_COPY);
        if self.unread.settings.is_none() {
            self.write_settings(&dir);
        } else {
            let scrubbed = match read_file_now(&path, None) {
                Stored::Value(data) => decode_settings(&data).is_some_and(|(mut saved, generation)| {
                    edit(&mut saved);
                    save_file(&path, None, &encode_settings(&saved, generation)).is_ok()
                }),
                Stored::Missing => true,
                Stored::Unread | Stored::Damaged => false,
            };
            if !scrubbed {
                let _ = rsm_sys::replace::remove(&path);
            }
        }
        rsm_sys::replace::purge(&path);
        rsm_sys::replace::purge(&dir.join(F_SETTINGS));
    }

    /// Quita las decisiones guardadas de `key` (un origen u otra clave de permisos).
    pub fn remove_permissions(&mut self, key: &str) {
        self.settings.permissions.retain(|(k, _)| k != key);
        self.dirty_settings = true;
        self.scrub_settings_copy(|s| s.permissions.retain(|(k, _)| k != key));
        if let Some(notes) = &mut self.unread.settings {
            notes.add(crate::pending::Note { kind: super::reread::PERMISSIONS, what: key.into(), since: 0 });
        }
    }

    /// «Restablecer permisos» de los sitios, con `reset`.
    pub fn reset_site_settings(&mut self, reset: ResetSites) {
        reset(&mut self.settings.permissions);
        self.dirty_settings = true;
        self.scrub_settings_copy(|s| reset(&mut s.permissions));
        self.unread.reset = Some(reset);
        if let Some(notes) = &mut self.unread.settings {
            notes.add(crate::pending::Note { kind: SITES, what: String::new(), since: 0 });
        }
    }
}

#[cfg(all(test, windows))]
mod tests;
