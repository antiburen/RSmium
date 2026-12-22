//! El portapapeles de las paginas: el del sistema o, en modo de prueba, uno en memoria para que
//! las pruebas no toquen el del usuario. Las pulsaciones en la barra de direcciones y demas campos
//! de la interfaz no pasan por aqui.

use rsm_sys::window::clipboard::{self, Contents};

pub(crate) enum PageClipboard {
    System,
    Memory(Contents),
}

impl PageClipboard {
    pub fn new(system: bool) -> PageClipboard {
        if system { PageClipboard::System } else { PageClipboard::Memory(Contents::default()) }
    }

    /// Lo que hay (la imagen solo si `image`).
    pub fn read(&self, image: bool) -> Option<Contents> {
        match self {
            PageClipboard::System => clipboard::get_contents(image).ok(),
            PageClipboard::Memory(c) => Some(Contents { image: c.image.clone().filter(|_| image), ..c.clone() }),
        }
    }

    pub fn write(&mut self, contents: Contents) -> bool {
        match self {
            PageClipboard::System => clipboard::set_contents(&contents).is_ok(),
            PageClipboard::Memory(c) => {
                *c = contents;
                true
            }
        }
    }
}
