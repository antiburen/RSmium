//! Direcciones y datos personales para el autorrelleno (sin tarjetas de pago). Apagado por
//! defecto; en disco, cifrado con DPAPI como el resto del perfil.

use crate::pending::{self, Backoff, Note, Notes};
use crate::profile;
use rsm_protocol::autofill::{FieldRole, MAX_VALUE};
use rsm_protocol::wire::{Reader, Wire, Writer};
use rsm_protocol::wire_struct;
use rsm_sys::replace::Stored;
use std::path::{Path, PathBuf};

pub const MAX_ADDRESSES: usize = 64;
const FILE: &str = "direcciones.bin";
const ENTROPY: &[u8] = b"rsmium-direcciones-v1";
/// Clase de borrado apuntado: una direccion, con sus campos seguidos.
const ADDRESS: u8 = 1;

wire_struct! {
    #[derive(Default)]
    pub struct Address {
        pub name: String,
        pub organization: String,
        pub street: String,
        pub city: String,
        pub region: String,
        pub postal_code: String,
        pub country: String,
        pub email: String,
        pub tel: String,
    }
}

impl Address {
    /// Campos editables: (etiqueta, valor).
    pub fn fields_mut(&mut self) -> [&mut String; 9] {
        [
            &mut self.name,
            &mut self.organization,
            &mut self.street,
            &mut self.city,
            &mut self.region,
            &mut self.postal_code,
            &mut self.country,
            &mut self.email,
            &mut self.tel,
        ]
    }

    pub fn fields(&self) -> [&String; 9] {
        [&self.name, &self.organization, &self.street, &self.city, &self.region, &self.postal_code, &self.country, &self.email, &self.tel]
    }

    pub fn is_empty(&self) -> bool {
        self.fields().iter().all(|f| f.trim().is_empty())
    }

    fn joined(&self) -> String {
        self.fields().map(String::as_str).join("\t")
    }

    /// Resumen de una linea para la lista de sugerencias.
    pub fn summary(&self) -> String {
        [&self.name, &self.street, &self.city].iter().filter(|s| !s.is_empty()).map(|s| s.as_str()).collect::<Vec<_>>().join(", ")
    }

    /// Valores para cada papel. El nombre se parte en nombre y apellidos por el primer espacio.
    pub fn values(&self) -> Vec<(FieldRole, String)> {
        let (given, family) = self.name.trim().split_once(' ').map_or((self.name.trim(), ""), |(a, b)| (a, b.trim()));
        let v = [
            (FieldRole::FullName, self.name.trim()),
            (FieldRole::GivenName, given),
            (FieldRole::FamilyName, family),
            (FieldRole::Organization, self.organization.trim()),
            (FieldRole::Street, self.street.trim()),
            (FieldRole::City, self.city.trim()),
            (FieldRole::Region, self.region.trim()),
            (FieldRole::PostalCode, self.postal_code.trim()),
            (FieldRole::Country, self.country.trim()),
            (FieldRole::Email, self.email.trim()),
            (FieldRole::Tel, self.tel.trim()),
        ];
        v.into_iter().filter(|(_, s)| !s.is_empty() && s.len() <= MAX_VALUE && !s.chars().any(char::is_control)).map(|(r, s)| (r, s.to_string())).collect()
    }
}

#[derive(Default)]
pub struct AddressBook {
    pub list: Vec<Address>,
    dir: Option<PathBuf>,
    pub dirty: bool,
    /// Con `Some`, lo guardado esta y no se ha podido leer: no se escribe encima, y lo nuevo se
    /// guarda al lado hasta poder juntarlo.
    unread: Option<Notes>,
    /// Hay algo guardado al lado.
    beside: bool,
    /// Lo de al lado esta y tampoco se puede leer: no se guarda nada.
    blocked: bool,
    retry: Backoff,
}

impl AddressBook {
    pub fn open(dir: Option<&Path>) -> AddressBook {
        let mut b = AddressBook { dir: dir.map(Path::to_path_buf), ..AddressBook::default() };
        b.read_beside();
        b.read(true);
        b
    }

    /// Lo guardado no se ha podido leer (todavia).
    pub fn unread(&self) -> bool {
        self.unread.is_some()
    }

    /// No se puede leer ni guardar nada: tampoco lo de al lado.
    pub fn blocked(&self) -> bool {
        self.unread.is_some() && self.blocked
    }

    fn read_beside(&mut self) {
        let Some(path) = self.dir.as_ref().map(|d| d.join(FILE)) else { return };
        let (saved, blocked) = pending::read_beside(&path, ENTROPY, decode);
        self.blocked = blocked;
        if let Some(saved) = saved {
            self.list = saved;
            self.beside = true;
        }
    }

    /// Junta lo leido, menos lo que se ha quitado desde entonces, con lo de ahora.
    fn join(&mut self, mut saved: Vec<Address>, gone: &[Note]) {
        saved.retain(|a| !gone.iter().any(|n| n.kind == ADDRESS && n.what == a.joined()));
        saved.truncate(MAX_ADDRESSES);
        for a in std::mem::replace(&mut self.list, saved) {
            if !self.list.contains(&a) && self.list.len() < MAX_ADDRESSES {
                self.list.push(a);
            }
        }
        self.dirty |= !gone.is_empty();
    }

    /// Lee lo guardado (`patient`: esperando a quien lo tenga).
    fn read(&mut self, patient: bool) {
        let Some(path) = self.dir.as_ref().map(|d| d.join(FILE)) else { return };
        let mut notes = self.unread.take().unwrap_or_else(|| Notes::open(&path));
        if !notes.ready(patient) {
            self.unread = Some(notes);
            return;
        }
        let read = if patient { profile::read_file } else { profile::read_file_now };
        let damaged = match read(&path, Some(ENTROPY)) {
            Stored::Unread => {
                self.unread = Some(notes);
                return;
            }
            Stored::Value(data) => match decode(&data) {
                Some(saved) => {
                    self.join(saved, notes.list());
                    false
                }
                None => true,
            },
            Stored::Damaged => true,
            Stored::Missing => false,
        };
        if damaged && !pending::set_aside(&path) {
            self.unread = Some(notes);
            return;
        }
        notes.done();
        self.dirty |= self.beside;
    }

    /// Escribe si hubo cambios. Sin haber leido lo que habia, vuelve a intentarlo.
    pub fn save(&mut self) {
        if self.unread.is_some() && self.retry.ready() {
            self.read(false);
        }
        if !self.dirty || self.blocked() {
            return;
        }
        let Some(d) = self.dir.clone() else {
            self.dirty = false;
            return;
        };
        let mut w = Writer::new();
        self.list.put(&mut w);
        let file = d.join(FILE);
        let side = rsm_sys::replace::beside(&file);
        let target = if self.unread.is_some() { &side } else { &file };
        if std::fs::create_dir_all(&d).is_ok() && profile::save_file(target, Some(ENTROPY), &w.buf).is_ok() {
            self.dirty = false;
            if self.unread.is_some() {
                self.beside = true;
            } else if !self.blocked && rsm_sys::replace::remove(&side).is_ok() {
                self.beside = false;
            }
        }
    }

    pub fn add(&mut self, a: Address) -> bool {
        if self.blocked() || a.is_empty() || self.list.len() >= MAX_ADDRESSES {
            return false;
        }
        self.list.push(a);
        self.dirty = true;
        true
    }

    pub fn remove(&mut self, i: usize) {
        if i < self.list.len() {
            let gone = self.list.remove(i);
            if let Some(notes) = &mut self.unread {
                notes.add(Note { kind: ADDRESS, what: gone.joined(), since: 0 });
            }
            self.dirty = true;
            // Lo apartado puede tener la que se esta borrando.
            if let Some(d) = &self.dir {
                rsm_sys::replace::purge(&d.join(FILE));
            }
        }
    }
}

fn decode(data: &[u8]) -> Option<Vec<Address>> {
    let mut r = Reader::new(data);
    Vec::<Address>::get(&mut r).ok().filter(|_| r.finish().is_ok())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn values_and_disk() {
        let a = Address { name: "Ana García López".into(), city: "Madrid".into(), postal_code: "28001".into(), ..Address::default() };
        let v = a.values();
        assert!(v.contains(&(FieldRole::GivenName, "Ana".into())));
        assert!(v.contains(&(FieldRole::FamilyName, "García López".into())));
        assert!(!v.iter().any(|(r, _)| *r == FieldRole::Street));
        let d = std::env::temp_dir().join(format!("rsm-direcciones-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        let mut b = AddressBook::open(Some(&d));
        assert!(!b.add(Address::default()));
        assert!(b.add(a));
        b.save();
        assert!(!std::fs::read(d.join(FILE)).unwrap().windows(6).any(|w| w == b"Madrid"));
        assert_eq!(AddressBook::open(Some(&d)).list[0].city, "Madrid");
        let _ = std::fs::remove_dir_all(&d);
    }
}
