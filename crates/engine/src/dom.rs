//! Quien posee el documento.
//!
//! El arbol es siempre del motor: del parser mientras se analiza y, con scripts, del propio
//! [`Dom`] cuando el analisis termina. La ventana de `rsm-webapi`, que es quien lo modifica
//! con scripts, lo recibe prestado solo mientras corre su codigo ([`Dom::lend`]) y lo
//! devuelve al volver. Nunca hay dos arboles ni se copia ninguno: se mueve una caja.
//!
//! La vista ([`crate::view::View`]) viaja igual, en el mismo momento: mientras corre un script
//! esta prestada al `Host` de la ventana, que responde con ella las consultas de geometria y
//! estilos y le aplica las mutaciones. Ver [`Lent`].

use crate::script::Script;
use rsm_dom::Document;
use rsm_html::{Notification, ParseEvent, Parser};
use rsm_webapi::Tree;
use std::cell::RefCell;
use std::ops::{Deref, DerefMut};
use std::rc::Rc;

pub(crate) struct Dom {
    tree: Tree,
    script: Option<Box<Script>>,
}

impl Dom {
    pub fn plain(parser: Parser) -> Dom {
        Dom { tree: Tree::Parsing(Box::new(parser)), script: None }
    }

    /// La ventana se creo con el parser dentro: el motor lo recupera.
    pub fn scripted_with(mut script: Script) -> Dom {
        let mut tree = Tree::empty();
        script.window.swap_tree(&mut tree);
        Dom { tree, script: Some(Box::new(script)) }
    }

    pub fn doc(&self) -> &Document {
        self.tree.get()
    }

    pub fn script(&self) -> Option<&Script> {
        self.script.as_deref()
    }

    /// La ventana de scripts, sin prestarle el documento: para decirle algo que no ejecuta nada.
    pub fn script_mut(&mut self) -> Option<&mut Script> {
        self.script.as_deref_mut()
    }
    pub fn scripted(&self) -> bool {
        self.script.is_some()
    }
    /// El documento aun tiene analizador.
    pub fn parsing(&mut self) -> bool {
        self.tree.parser().is_some()
    }

    /// Presta el arbol a la ventana mientras dura `f`.
    pub fn lend<R>(&mut self, f: impl FnOnce(&mut Script) -> R) -> Option<R> {
        let s = self.script.as_deref_mut()?;
        s.window.swap_tree(&mut self.tree);
        let r = f(s);
        s.window.swap_tree(&mut self.tree);
        Some(r)
    }

    /// Cambia el documento de sitio entre el motor y la ventana (ver [`Dom::lend`], que lo hace
    /// para una llamada).
    pub fn swap(&mut self) {
        if let Some(s) = &mut self.script {
            s.window.swap_tree(&mut self.tree);
        }
    }

    /// Cambia el arbol que tiene el motor por otro (el de un documento en blanco).
    pub fn replace_tree(&mut self, tree: Tree) -> Tree {
        std::mem::replace(&mut self.tree, tree)
    }

    /// Documento modificable: solo sin scripts; con ellos, los cambios son de la ventana.
    pub fn plain_mut(&mut self) -> Option<&mut Document> {
        match self.script {
            None => Some(self.tree.get_mut()),
            Some(_) => None,
        }
    }

    /// Quedan scripts del documento por ejecutar.
    pub fn pending_scripts(&self) -> bool {
        self.script.as_ref().is_some_and(|s| s.window.pending_scripts() > 0)
    }

    /// Bytes del heap de JavaScript.
    pub fn js_bytes(&self) -> usize {
        self.script.as_ref().map_or(0, |s| s.window.js_heap_bytes())
    }

    // --- El parser, mientras exista: con scripts, al terminar queda solo el documento. ---

    pub fn feed(&mut self, data: &[u8]) {
        if let Some(p) = self.tree.parser() {
            p.feed(data);
        }
    }
    pub fn feed_str(&mut self, text: &str) {
        if let Some(p) = self.tree.parser() {
            p.feed_str(text);
        }
    }
    /// Lo que no cabe en el arbol de los elementos de un documento XML.
    pub fn take_xml_extras(&mut self) -> Vec<rsm_html::XmlExtra> {
        self.tree.parser().map(|p| p.take_xml_extras()).unwrap_or_default()
    }
    /// Codificacion que decidio el parser, mientras exista.
    pub fn encoding(&mut self) -> Option<rsm_html::Encoding> {
        self.tree.parser().and_then(|p| p.encoding())
    }
    pub fn finish(&mut self) {
        if let Some(p) = self.tree.parser() {
            p.finish();
        }
    }
    pub fn run(&mut self) -> ParseEvent {
        self.tree.parser().map_or(ParseEvent::NeedInput, |p| p.run())
    }
    pub fn take_notifications(&mut self) -> Vec<Notification> {
        self.tree.parser().map(|p| p.take_notifications()).unwrap_or_default()
    }
    /// Que el parser anote (o no) los nodos que inserta, para `MutationObserver`.
    pub fn record_insertions(&mut self, on: bool) {
        if let Some(p) = self.tree.parser() {
            p.set_record_insertions(on);
        }
    }
    pub fn take_insertions(&mut self) -> Vec<rsm_html::Insertion> {
        self.tree.parser().map(|p| p.take_insertions()).unwrap_or_default()
    }
    pub fn script_finished(&mut self) {
        if let Some(p) = self.tree.parser() {
            p.script_finished();
        }
    }
}

/// Hueco por el que la vista se presta al `Host` de los scripts.
pub(crate) type Loan<T> = Rc<RefCell<Option<Box<T>>>>;

/// Valor que se puede prestar entero durante una llamada. Fuera de ella se usa como el valor
/// mismo; dentro, quien lo presto no ejecuta codigo (esta esperando a que la llamada vuelva),
/// asi que nunca lo encuentra ausente.
pub(crate) struct Lent<T>(Option<Box<T>>);

impl<T> Lent<T> {
    pub fn new(v: T) -> Self {
        Lent(Some(Box::new(v)))
    }

    /// Cambia el valor por otro, sin estar prestado.
    pub fn replace(&mut self, v: Box<T>) -> Box<T> {
        self.0.replace(v).expect("la vista solo falta mientras corre un script")
    }

    /// Deja el valor en `loan` hasta [`Lent::end`].
    pub fn begin(&mut self, loan: &Loan<T>) {
        *loan.borrow_mut() = self.0.take();
    }

    pub fn end(&mut self, loan: &Loan<T>) {
        if let Some(v) = loan.borrow_mut().take() {
            self.0 = Some(v);
        }
    }

    /// Presta el valor a traves de `loan` mientras dura `f`.
    pub fn lend<R>(&mut self, loan: &Loan<T>, f: impl FnOnce() -> R) -> R {
        *loan.borrow_mut() = self.0.take();
        let r = f();
        if let Some(v) = loan.borrow_mut().take() {
            self.0 = Some(v);
        }
        r
    }
}

impl<T> Deref for Lent<T> {
    type Target = T;
    fn deref(&self) -> &T {
        self.0.as_deref().expect("la vista solo falta mientras corre un script")
    }
}

impl<T> DerefMut for Lent<T> {
    fn deref_mut(&mut self) -> &mut T {
        self.0.as_deref_mut().expect("la vista solo falta mientras corre un script")
    }
}
