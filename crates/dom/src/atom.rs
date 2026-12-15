//! Nombres internados (etiquetas y atributos). Comparar dos `Atom` es comparar dos `u32`.
//!
//! La tabla es por hilo y no se libera: solo debe usarse para nombres, no para valores.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;

/// Nombre internado. No es `Send`: su indice solo vale en el hilo que lo creo.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Atom(u32, PhantomData<Rc<()>>);

#[derive(Default)]
struct Table {
    ids: HashMap<Rc<str>, u32>,
    names: Vec<Rc<str>>,
}

thread_local! {
    static TABLE: RefCell<Table> = RefCell::default();
}

impl Atom {
    pub fn new(name: &str) -> Self {
        TABLE.with_borrow_mut(|t| {
            if let Some(&id) = t.ids.get(name) {
                return Self(id, PhantomData);
            }
            let id = t.names.len() as u32;
            let name: Rc<str> = name.into();
            t.names.push(name.clone());
            t.ids.insert(name, id);
            Self(id, PhantomData)
        })
    }

    pub fn as_str(self) -> Rc<str> {
        TABLE.with_borrow(|t| t.names[self.0 as usize].clone())
    }
}

impl PartialEq<str> for Atom {
    fn eq(&self, other: &str) -> bool {
        TABLE.with_borrow(|t| &*t.names[self.0 as usize] == other)
    }
}

impl PartialEq<&str> for Atom {
    fn eq(&self, other: &&str) -> bool {
        *self == **other
    }
}

impl From<&str> for Atom {
    fn from(s: &str) -> Self {
        Self::new(s)
    }
}

impl fmt::Debug for Atom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        write!(f, "{:?}", self.as_str())
    }
}

impl fmt::Display for Atom {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.write_str(&self.as_str())
    }
}
