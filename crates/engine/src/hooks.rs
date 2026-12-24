//! Eventos que el motor ofrece a los scripts antes de ejecutar la accion por defecto.
//! [`crate::script::trusted`] los traduce a los eventos de confianza de `rsm-webapi`.

use rsm_dom::NodeId;

#[derive(Clone, Debug, PartialEq)]
pub(crate) enum DomEvent {
    /// `mousedown`, `mouseup`, `click`, `dblclick`, `auxclick`, `contextmenu` o `mousemove`,
    /// en px CSS.
    Mouse { kind: &'static str, x: f32, y: f32, button: u8, clicks: u8 },
    /// `mouseover`, `mouseout`, `mouseenter` o `mouseleave`, con el elemento del otro lado.
    Hover { kind: &'static str, x: f32, y: f32, related: Option<NodeId> },
    /// `wheel`, con el desplazamiento en px CSS.
    Wheel { x: f32, y: f32, dx: f32, dy: f32 },
    /// `keydown` o `keyup`; `vk` es el codigo virtual de la tecla.
    Key { kind: &'static str, key: crate::host::Key, vk: u16 },
    /// `keypress` de un caracter.
    KeyPress(char),
    /// `beforeinput` con el texto que se va a insertar y su `inputType`.
    BeforeInput(String, &'static str),
    /// `input` de un cambio que no es teclear (pegar, cortar), con su `inputType`.
    Input(&'static str),
    /// `animation*` o `transition*`: nombre de la animacion o propiedad y tiempo transcurrido en
    /// segundos.
    Anim { kind: &'static str, name: std::rc::Rc<str>, elapsed: f32, pseudo: Option<rsm_css::PseudoElement>, id: u64 },
    /// `scroll` y `scrollend` de una caja o un campo: a diferencia de los del documento, no
    /// burbujean.
    BoxScroll(&'static str),
    /// Eventos sin datos: `input`, `change`, `submit`, `reset`, `scroll`, `toggle`...
    Simple(&'static str),
}
