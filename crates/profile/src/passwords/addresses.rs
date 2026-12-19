//! Direcciones y datos personales para el autorrelleno (sin tarjetas de pago). Apagado por
//! defecto; en disco, cifrado con DPAPI como el resto del perfil.

use crate::profile;
use rsm_protocol::autofill::{FieldRole, MAX_VALUE};
use rsm_protocol::wire::{Reader, Wire, Writer};
use rsm_protocol::wire_struct;
use std::path::{Path, PathBuf};

pub const MAX_ADDRESSES: usize = 64;
const FILE: &str = "direcciones.bin";
const ENTROPY: &[u8] = b"rsmium-direcciones-v1";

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
}

impl AddressBook {
    pub fn open(dir: Option<&Path>) -> AddressBook {
        let mut b = AddressBook { dir: dir.map(Path::to_path_buf), ..AddressBook::default() };
        if let Some(d) = dir
            && let Some(data) = profile::load_file(&d.join(FILE), Some(ENTROPY))
        {
            let mut r = Reader::new(&data);
            if let Ok(v) = Vec::<Address>::get(&mut r)
                && r.finish().is_ok()
            {
                b.list = v;
                b.list.truncate(MAX_ADDRESSES);
            }
        }
        b
    }

    pub fn save(&mut self) {
        if !self.dirty {
            return;
        }
        let Some(d) = self.dir.clone() else {
            self.dirty = false;
            return;
        };
        let mut w = Writer::new();
        self.list.put(&mut w);
        if std::fs::create_dir_all(&d).is_ok() && profile::save_file(&d.join(FILE), Some(ENTROPY), &w.buf).is_ok() {
            self.dirty = false;
        }
    }

    pub fn add(&mut self, a: Address) -> bool {
        if a.is_empty() || self.list.len() >= MAX_ADDRESSES {
            return false;
        }
        self.list.push(a);
        self.dirty = true;
        true
    }

    pub fn remove(&mut self, i: usize) {
        if i < self.list.len() {
            self.list.remove(i);
            self.dirty = true;
        }
    }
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
