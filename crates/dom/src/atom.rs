//! Nombres internados (etiquetas y atributos). Comparar dos `Atom` es comparar dos `u32`.
//!
//! La tabla es por hilo y no se libera: solo debe usarse para nombres, no para valores.
//! Tiene un tope: superado [`MAX_ATOMS`] o [`MAX_ATOM_BYTES`], los nombres nuevos se reducen todos
//! a [`Atom::OVERFLOW`]. Solo una pagina hostil llega ahi, y solo estropea su propio contenido.

use std::cell::RefCell;
use std::collections::HashMap;
use std::fmt;
use std::marker::PhantomData;
use std::rc::Rc;

/// Nombres distintos que admite la tabla de un hilo.
pub const MAX_ATOMS: usize = 1 << 17;
/// Bytes de texto que admite la tabla de un hilo.
pub const MAX_ATOM_BYTES: usize = 8 << 20;
const OVERFLOW_NAME: &str = "rsm-nombre-descartado";

/// Nombre internado. No es `Send`: su indice solo vale en el hilo que lo creo.
#[derive(Clone, Copy, PartialEq, Eq, Hash)]
pub struct Atom(u32, PhantomData<Rc<()>>);

#[derive(Default)]
struct Table {
    ids: HashMap<Rc<str>, u32>,
    names: Vec<Rc<str>>,
    bytes: usize,
}

thread_local! {
    static TABLE: RefCell<Table> = RefCell::default();
}

impl Atom {
    /// Sustituye a los nombres que ya no caben en la tabla.
    pub const OVERFLOW: Self = Self(u32::MAX, PhantomData);

    pub fn new(name: &str) -> Self {
        TABLE.with_borrow_mut(|t| {
            if let Some(&id) = t.ids.get(name) {
                return Self(id, PhantomData);
            }
            if t.names.len() >= MAX_ATOMS || t.bytes + name.len() > MAX_ATOM_BYTES {
                return Self::OVERFLOW;
            }
            t.bytes += name.len();
            let id = t.names.len() as u32;
            let name: Rc<str> = name.into();
            t.names.push(name.clone());
            t.ids.insert(name, id);
            Self(id, PhantomData)
        })
    }

    pub fn as_str(self) -> Rc<str> {
        TABLE.with_borrow(|t| match t.names.get(self.0 as usize) {
            Some(n) => n.clone(),
            None => OVERFLOW_NAME.into(),
        })
    }
}

impl PartialEq<str> for Atom {
    fn eq(&self, other: &str) -> bool {
        TABLE.with_borrow(|t| t.names.get(self.0 as usize).map_or(OVERFLOW_NAME, |n| n) == other)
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
