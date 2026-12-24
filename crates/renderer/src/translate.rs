//! De los mensajes del navegador a lo que entiende el motor: la entrada del usuario y las novedades
//! del reproductor; y las ventanas, en los dos sentidos.

use rsm_engine::host as e;
use rsm_protocol as p;
use rsm_sys::ipc::{SharedAccess, SharedHandle, SharedMemory};
use rsm_sys::window::vk;

fn mods(m: &p::Modifiers) -> e::Modifiers {
    e::Modifiers { shift: m.shift, ctrl: m.ctrl, alt: m.alt, meta: m.meta }
}

fn button(b: p::MouseButton) -> e::MouseButton {
    match b {
        p::MouseButton::Left => e::MouseButton::Left,
        p::MouseButton::Right => e::MouseButton::Right,
        p::MouseButton::Middle => e::MouseButton::Middle,
        _ => e::MouseButton::Other,
    }
}

pub(crate) fn key(k: u16) -> e::Key {
    match k {
        vk::TAB => e::Key::Tab,
        vk::RETURN => e::Key::Enter,
        vk::ESCAPE => e::Key::Escape,
        vk::SPACE => e::Key::Space,
        vk::BACK => e::Key::Backspace,
        vk::DELETE => e::Key::Delete,
        vk::LEFT => e::Key::Left,
        vk::RIGHT => e::Key::Right,
        vk::UP => e::Key::Up,
        vk::DOWN => e::Key::Down,
        vk::HOME => e::Key::Home,
        vk::END => e::Key::End,
        vk::PAGE_UP => e::Key::PageUp,
        vk::PAGE_DOWN => e::Key::PageDown,
        k if k == vk::F1 + 3 => e::Key::F4,
        _ => e::Key::Other,
    }
}

pub(crate) fn input(ev: &p::InputEvent) -> Option<e::InputEvent> {
    use p::InputEvent as I;
    Some(match ev {
        I::MouseMove { x, y, buttons, mods: m } => e::InputEvent::MouseMove { x: *x, y: *y, left: buttons & 1 != 0, mods: mods(m) },
        I::MouseDown { button: b, x, y, clicks, mods: m } => e::InputEvent::MouseDown { button: button(*b), x: *x, y: *y, clicks: *clicks, mods: mods(m) },
        I::MouseUp { button: b, x, y, mods: m } => e::InputEvent::MouseUp { button: button(*b), x: *x, y: *y, mods: mods(m) },
        I::MouseLeave {} => e::InputEvent::MouseLeave,
        I::MouseMotion { dx, dy, buttons, mods: m } => e::InputEvent::MouseMotion { dx: *dx, dy: *dy, left: buttons & 1 != 0, mods: mods(m) },
        I::Wheel { x, y, dx, dy, precise, mods: m } => e::InputEvent::Wheel { x: *x, y: *y, dx: *dx, dy: *dy, precise: *precise, mods: mods(m) },
        I::Key { key: k, pressed: true, mods: m, .. } => e::InputEvent::KeyDown { key: key(*k), vk: *k, mods: mods(m) },
        I::Key { key: k, mods: m, .. } => e::InputEvent::KeyUp { key: key(*k), vk: *k, mods: mods(m) },
        I::SystemMediaKey { key: k, mods: m } => e::InputEvent::SystemMediaKey { key: key(*k), vk: *k, mods: mods(m) },
        I::Text { text } => e::InputEvent::Text(text.clone()),
        I::ImeStart {} => return None,
        I::ImePreedit { text, cursor } => e::InputEvent::ImePreedit { text: text.clone(), cursor: cursor.map(|c| c as usize) },
        I::ImeCommit { text } => e::InputEvent::ImeCommit(text.clone()),
        I::ImeEnd {} => e::InputEvent::ImeEnd,
        I::Focus { focused } => e::InputEvent::Focus(*focused),
    })
}

/// Traduce una novedad del reproductor. La memoria compartida se abre aqui, de solo lectura.
pub(crate) fn media_update(ev: p::MediaEvent) -> Option<rsm_engine::MediaUpdate> {
    use p::MediaEvent as E;
    use rsm_engine::MediaUpdate as U;
    use rsm_media::element::Update as S;
    let open_as = |handle: u64, len: usize, access| {
        let shm = SharedMemory::open_received(SharedHandle(handle), len, access).ok()?;
        Some(Box::new(crate::media::Shm(shm)))
    };
    let open = |handle: u64, len: usize| open_as(handle, len, SharedAccess::ReadOnly);
    Some(match ev {
        E::Control { handle } => U::Control(open(handle, rsm_media::shared::CONTROL_LEN)?),
        E::Frames { handle, len, width, height } => U::Frames { memory: open(handle, usize::try_from(len).ok()?)?, width, height },
        E::Metadata { duration, width, height, has_audio, has_video, seekable } => {
            U::State(S::Metadata { duration, width, height, has_audio, has_video, seekable })
        }
        E::Ready { state } => U::State(S::Ready(state)),
        E::Resize { width, height } => U::State(S::Resize { width, height }),
        E::Buffered { ranges, done } => U::State(S::Buffered { ranges, done }),
        E::Seeked { seq, ticks } => U::State(S::Seeked { seq, ticks }),
        E::Ended {} => U::State(S::Ended),
        E::Looped {} => U::State(S::Looped),
        E::Error { code, message } => U::State(S::Error { code, message }),
        E::Origin { opaque } => U::Origin { opaque },
        E::Decoder { gpu } => U::Decoder { gpu },
        // La escribe el renderer: es lo unico que abre con escritura.
        E::AudioRing { handle, len } => U::AudioRing(open_as(handle, usize::try_from(len).ok()?, SharedAccess::ReadWrite)?),
    })
}

/// La ventana de la que habla un script, para el navegador.
pub(crate) fn window_ref(w: e::WindowRef) -> p::WindowRef {
    match w {
        e::WindowRef::Top => p::WindowRef::Top {},
        e::WindowRef::Parent => p::WindowRef::Parent {},
        e::WindowRef::Child(frame) => p::WindowRef::Child { frame },
        e::WindowRef::Frame(id) => p::WindowRef::Frame { id },
        e::WindowRef::Opener => p::WindowRef::Opener {},
        e::WindowRef::Popup(key) => p::WindowRef::Popup { key },
        e::WindowRef::Window(id) => p::WindowRef::Window { id },
        e::WindowRef::Member(page) => p::WindowRef::Member { page },
        e::WindowRef::Named(base, sel) => {
            use p::window_base as b;
            let (base, id) = match base {
                e::NamedBase::Top => (b::TOP, 0),
                e::NamedBase::Parent => (b::PARENT, 0),
                e::NamedBase::Child(k) => (b::CHILD, k),
                e::NamedBase::Frame(id) => (b::FRAME, id),
            };
            let (index, name) = match sel {
                e::FrameSel::Index(i) => (i, String::new()),
                e::FrameSel::Name(n) => (u32::MAX, n.to_string()),
            };
            p::WindowRef::Named { base, id, index, name }
        }
    }
}

/// La ventana de la que habla el navegador, como la conoce el motor.
pub(crate) fn incoming_ref(r: p::WindowRef) -> Option<e::WindowRef> {
    Some(match r {
        p::WindowRef::Top {} => e::WindowRef::Top,
        p::WindowRef::Parent {} => e::WindowRef::Parent,
        p::WindowRef::Child { frame } => e::WindowRef::Child(frame),
        p::WindowRef::Frame { id } => e::WindowRef::Frame(id),
        // Un hermano con nombre: el mismo objeto que `parent.frames[nombre]`.
        p::WindowRef::Named { base, index: u32::MAX, name, .. } if base == p::window_base::PARENT => {
            e::WindowRef::Named(e::NamedBase::Parent, e::FrameSel::Name(name.into()))
        }
        p::WindowRef::Named { .. } => return None,
        p::WindowRef::Opener {} => e::WindowRef::Opener,
        p::WindowRef::Popup { key } => e::WindowRef::Popup(key),
        p::WindowRef::Window { id } => e::WindowRef::Window(id),
        p::WindowRef::Member { page } => e::WindowRef::Member(page),
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keys_and_events() {
        assert_eq!(key(vk::RETURN), e::Key::Enter);
        assert_eq!(key(0x73), e::Key::F4);
        assert_eq!(key(0x41), e::Key::Other);
        let m = p::Modifiers::default();
        assert!(matches!(input(&p::InputEvent::MouseMove { x: 1, y: 2, buttons: 5, mods: m }), Some(e::InputEvent::MouseMove { left: true, .. })));
        assert!(matches!(
            input(&p::InputEvent::Key { key: vk::TAB, scancode: 0, pressed: false, repeat: false, mods: m }),
            Some(e::InputEvent::KeyUp { key: e::Key::Tab, .. })
        ));
        assert!(input(&p::InputEvent::ImeStart {}).is_none());
    }
}
