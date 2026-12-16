//! Adaptador entre el proceso renderer y `rsm-engine`: traduce los tipos del protocolo a los
//! del motor y los servicios del motor a mensajes para el navegador.
//!
//! El motor no conoce `rsm-protocol`. Lo que aqui no tiene traduccion (dialogos, cookies,
//! almacenamiento, permisos) solo lo piden los scripts, que el motor aun no ejecuta.

use super::engine::{EngineHost, EngineInit, FetchRequest, NavigationRequest, PageEngine, PaintOutput};
use rsm_engine::Page;
use rsm_engine::host as e;
use rsm_gfx::IRect;
use rsm_protocol as p;
use rsm_sys::window::vk;
use std::time::Instant;

pub fn create(init: EngineInit) -> Box<dyn PageEngine> {
    let options = e::PageOptions {
        fonts: init.fonts,
        width: init.width,
        height: init.height,
        scale: init.scale,
        zoom: init.zoom,
        visible: init.visible,
        dark: init.scheme == p::ColorScheme::Dark,
        // El protocolo aun no transmite esta preferencia del sistema.
        reduced_motion: false,
        waker: init.waker,
    };
    Box::new(Engine { page: Page::new(options), timing: None })
}

struct Engine {
    page: Page,
    /// Inicio del documento y si ya se anoto su primer pintado, para el diagnostico de tiempos.
    timing: Option<(Instant, bool)>,
}

/// Anota en la consola de la pagina un tiempo medido desde que llego su cabecera.
fn note(host: &mut dyn EngineHost, what: &str, since: Instant) {
    let ms = since.elapsed().as_secs_f64() * 1000.0;
    host.console(p::ConsoleLevel::Debug, &format!("{what}: {ms:.0} ms"), "rsm:tiempos", 0);
}

/// Servicios del proceso vistos por el motor.
struct Bridge<'a>(&'a mut dyn EngineHost);

fn rect(r: IRect) -> p::Rect {
    p::Rect::new(r.x, r.y, r.w, r.h)
}

impl e::Host for Bridge<'_> {
    fn fetch(&mut self, r: e::FetchRequest) -> e::RequestId {
        let mut req = FetchRequest::get(
            &r.url,
            match r.destination {
                e::Destination::Style => p::Destination::Style,
                e::Destination::Image => p::Destination::Image,
                e::Destination::Font => p::Destination::Font,
            },
        );
        req.mode = match r.mode {
            e::RequestMode::NoCors => p::RequestMode::NoCors,
            e::RequestMode::Cors => p::RequestMode::Cors,
        };
        req.credentials = match r.credentials {
            e::Credentials::Omit => p::Credentials::Omit,
            e::Credentials::SameOrigin => p::Credentials::SameOrigin,
            e::Credentials::Include => p::Credentials::Include,
        };
        req.referrer_policy = match r.referrer_policy {
            None => p::ReferrerPolicy::Default,
            Some(e::ReferrerPolicy::NoReferrer) => p::ReferrerPolicy::NoReferrer,
            Some(e::ReferrerPolicy::NoReferrerWhenDowngrade) => p::ReferrerPolicy::NoReferrerWhenDowngrade,
            Some(e::ReferrerPolicy::SameOrigin) => p::ReferrerPolicy::SameOrigin,
            Some(e::ReferrerPolicy::Origin) => p::ReferrerPolicy::Origin,
            Some(e::ReferrerPolicy::StrictOrigin) => p::ReferrerPolicy::StrictOrigin,
            Some(e::ReferrerPolicy::OriginWhenCrossOrigin) => p::ReferrerPolicy::OriginWhenCrossOrigin,
            Some(e::ReferrerPolicy::StrictOriginWhenCrossOrigin) => p::ReferrerPolicy::StrictOriginWhenCrossOrigin,
            Some(e::ReferrerPolicy::UnsafeUrl) => p::ReferrerPolicy::UnsafeUrl,
        };
        self.0.fetch(req)
    }
    fn cancel_fetch(&mut self, id: e::RequestId) {
        self.0.cancel_fetch(id);
    }
    fn set_title(&mut self, title: &str) {
        self.0.set_title(title);
    }
    fn set_favicon(&mut self, width: u32, height: u32, rgba: Vec<u8>) {
        self.0.set_favicon(width, height, rgba);
    }
    fn set_cursor(&mut self, c: e::Cursor) {
        use e::Cursor as C;
        self.0.set_cursor(match c {
            C::Arrow => p::Cursor::Arrow,
            C::Text => p::Cursor::Text,
            C::Hand => p::Cursor::Hand,
            C::Wait => p::Cursor::Wait,
            C::Progress => p::Cursor::Progress,
            C::Crosshair => p::Cursor::Crosshair,
            C::Move => p::Cursor::Move,
            C::ResizeNS => p::Cursor::ResizeNS,
            C::ResizeEW => p::Cursor::ResizeEW,
            C::ResizeNWSE => p::Cursor::ResizeNWSE,
            C::ResizeNESW => p::Cursor::ResizeNESW,
            C::NotAllowed => p::Cursor::NotAllowed,
            C::Help => p::Cursor::Help,
            C::Hidden => p::Cursor::Hidden,
        });
    }
    fn set_hover_link(&mut self, url: Option<&str>) {
        self.0.set_hover_link(url);
    }
    fn navigate(&mut self, r: e::NavigationRequest) {
        self.0.navigate(NavigationRequest {
            url: r.url,
            method: r.method.to_string(),
            body: r.body,
            content_type: r.content_type,
            disposition: match r.disposition {
                e::Disposition::CurrentTab => p::Disposition::CurrentTab,
                e::Disposition::ForegroundTab => p::Disposition::NewForegroundTab,
                e::Disposition::BackgroundTab => p::Disposition::NewBackgroundTab,
                e::Disposition::NewWindow => p::Disposition::NewWindow,
            },
            user_gesture: r.user_gesture,
            replace: r.replace,
        });
    }
    fn context_menu(&mut self, m: e::ContextMenu) {
        use p::edit_flags as f;
        let fl = m.flags;
        let bits = [(fl.undo, f::CAN_UNDO), (fl.redo, f::CAN_REDO), (fl.cut, f::CAN_CUT), (fl.copy, f::CAN_COPY), (fl.paste, f::CAN_PASTE), (fl.delete, f::CAN_DELETE), (fl.select_all, f::CAN_SELECT_ALL)];
        self.0.context_menu(p::ContextMenuInfo {
            x: m.x,
            y: m.y,
            link_url: m.link_url,
            link_text: m.link_text,
            media: if m.image_url.is_some() { p::MediaKind::Image } else { p::MediaKind::None },
            src_url: m.image_url,
            selection: m.selection,
            editable: m.editable,
            edit_flags: bits.iter().filter(|b| b.0).fold(0, |a, b| a | b.1),
        });
    }
    fn load_state(&mut self, state: e::LoadState, progress: f32) {
        let s = match state {
            e::LoadState::Started => p::LoadState::Started,
            e::LoadState::Interactive => p::LoadState::Interactive,
            e::LoadState::Complete => p::LoadState::Complete,
            e::LoadState::Failed => p::LoadState::Failed,
        };
        self.0.load_state(s, progress);
    }
    fn find_result(&mut self, find_id: u32, matches: u32, active: u32) {
        self.0.find_result(find_id, matches, active, true);
    }
    fn warn(&mut self, message: &str, source: &str) {
        let cut = |s: &str, max: usize| s.chars().take(max).collect::<String>();
        self.0.console(p::ConsoleLevel::Warning, &cut(message, 1024), &cut(source, 1024), 0);
    }
    fn clipboard_write(&mut self, command_id: u32, text: &str) {
        self.0.clipboard_write(command_id, text);
    }
    fn same_document_navigation(&mut self, url: &str, replace: bool) {
        self.0.same_document_navigation(url, replace);
    }
    fn text_input_state(&mut self, editable: bool, caret: IRect) {
        self.0.text_input_state(editable, rect(caret));
    }
    fn invalidate(&mut self, r: Option<IRect>) {
        self.0.invalidate(r.map(rect));
    }
    fn request_frame(&mut self) {
        self.0.request_animation_frame();
    }
    fn digest(&mut self, alg: e::HashAlg, data: &[u8]) -> Option<Vec<u8>> {
        use rsm_sys::crypto::HashAlg as H;
        let alg = match alg {
            e::HashAlg::Sha256 => H::Sha256,
            e::HashAlg::Sha384 => H::Sha384,
            e::HashAlg::Sha512 => H::Sha512,
        };
        rsm_sys::crypto::hash(alg, data).ok()
    }
}

fn head(h: &p::ResponseHead) -> e::ResponseHead {
    e::ResponseHead {
        url: h.url.clone(),
        status: h.status,
        content_type: h.content_type.clone(),
        headers: h.headers.clone(),
        opaque: matches!(h.kind, p::ResponseKind::Opaque | p::ResponseKind::OpaqueRedirect),
    }
}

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

fn key(k: u16) -> e::Key {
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

fn input(ev: &p::InputEvent) -> Option<e::InputEvent> {
    use p::InputEvent as I;
    Some(match ev {
        I::MouseMove { x, y, buttons, mods: m } => e::InputEvent::MouseMove { x: *x, y: *y, left: buttons & 1 != 0, mods: mods(m) },
        I::MouseDown { button: b, x, y, clicks, mods: m } => e::InputEvent::MouseDown { button: button(*b), x: *x, y: *y, clicks: *clicks, mods: mods(m) },
        I::MouseUp { button: b, x, y, mods: m } => e::InputEvent::MouseUp { button: button(*b), x: *x, y: *y, mods: mods(m) },
        I::MouseLeave {} => e::InputEvent::MouseLeave,
        I::Wheel { x, y, dx, dy, precise, mods: m } => e::InputEvent::Wheel { x: *x, y: *y, dx: *dx, dy: *dy, precise: *precise, mods: mods(m) },
        I::Key { key: k, pressed: true, mods: m, .. } => e::InputEvent::KeyDown { key: key(*k), mods: mods(m) },
        I::Key { key: k, mods: m, .. } => e::InputEvent::KeyUp { key: key(*k), mods: mods(m) },
        I::Text { text } => e::InputEvent::Text(text.clone()),
        I::ImeStart {} => return None,
        I::ImePreedit { text, cursor } => e::InputEvent::ImePreedit { text: text.clone(), cursor: cursor.map(|c| c as usize) },
        I::ImeCommit { text } => e::InputEvent::ImeCommit(text.clone()),
        I::ImeEnd {} => e::InputEvent::ImeEnd,
        I::Focus { focused } => e::InputEvent::Focus(*focused),
    })
}

impl Engine {
    /// La carga termina cuando, ya pintada, no quedan recursos ni trabajo en otros hilos.
    fn note_complete(&mut self, host: &mut dyn EngineHost) {
        if let Some((since, true)) = self.timing
            && self.page.idle()
        {
            self.timing = None;
            note(host, "carga completa", since);
        }
    }
}

impl PageEngine for Engine {
    fn load_document(&mut self, host: &mut dyn EngineHost, _doc: p::DocumentId, response: &p::ResponseHead, _secure_context: bool) {
        self.timing = Some((Instant::now(), false));
        self.page.load_document(&mut Bridge(host), &head(response), None);
    }
    fn document_data(&mut self, host: &mut dyn EngineHost, data: &[u8]) {
        self.page.document_data(&mut Bridge(host), data);
    }
    fn document_end(&mut self, host: &mut dyn EngineHost, error: Option<p::NetErrorCode>) {
        self.page.document_end(&mut Bridge(host), error.is_some());
    }
    fn fetch_response(&mut self, host: &mut dyn EngineHost, id: p::RequestId, h: &p::ResponseHead) {
        self.page.fetch_response(&mut Bridge(host), id, &head(h));
    }
    fn fetch_data(&mut self, host: &mut dyn EngineHost, id: p::RequestId, data: &[u8]) {
        self.page.fetch_data(&mut Bridge(host), id, data);
    }
    fn fetch_end(&mut self, host: &mut dyn EngineHost, id: p::RequestId, error: Option<p::NetErrorCode>) {
        self.page.fetch_end(&mut Bridge(host), id, error.is_none());
    }
    fn resize(&mut self, host: &mut dyn EngineHost, width: u32, height: u32, scale: f32) {
        self.page.resize(&mut Bridge(host), width, height, scale);
    }
    fn set_zoom(&mut self, host: &mut dyn EngineHost, zoom: f32) {
        self.page.set_zoom(&mut Bridge(host), zoom);
    }
    fn set_visible(&mut self, host: &mut dyn EngineHost, visible: bool) {
        self.page.set_visible(&mut Bridge(host), visible);
    }
    fn set_color_scheme(&mut self, host: &mut dyn EngineHost, scheme: p::ColorScheme) {
        self.page.set_dark(&mut Bridge(host), scheme == p::ColorScheme::Dark);
    }
    fn input(&mut self, host: &mut dyn EngineHost, event: &p::InputEvent) {
        if let Some(ev) = input(event) {
            self.page.input(&mut Bridge(host), &ev);
        }
    }
    fn find(&mut self, host: &mut dyn EngineHost, find_id: u32, text: &str, forward: bool, match_case: bool, find_next: bool) {
        self.page.find(&mut Bridge(host), find_id, text, forward, match_case, find_next);
    }
    fn stop_find(&mut self, host: &mut dyn EngineHost, action: p::StopFindAction) {
        let a = match action {
            p::StopFindAction::Clear => e::StopFind::Clear,
            p::StopFindAction::KeepSelection => e::StopFind::KeepSelection,
            p::StopFindAction::ActivateSelection => e::StopFind::Activate,
        };
        self.page.stop_find(&mut Bridge(host), a);
    }
    fn edit(&mut self, host: &mut dyn EngineHost, command: p::EditCommand, command_id: u32, text: Option<&str>) {
        use p::EditCommand as C;
        let c = match command {
            C::Undo => e::EditCommand::Undo,
            C::Redo => e::EditCommand::Redo,
            C::Cut => e::EditCommand::Cut,
            C::Copy => e::EditCommand::Copy,
            C::Paste => e::EditCommand::Paste,
            C::Delete => e::EditCommand::Delete,
            C::SelectAll => e::EditCommand::SelectAll,
            C::Unselect => e::EditCommand::Unselect,
        };
        self.page.edit(&mut Bridge(host), c, command_id, text);
    }
    fn stop(&mut self, host: &mut dyn EngineHost) {
        self.page.stop(&mut Bridge(host));
    }
    fn restore_same_document(&mut self, host: &mut dyn EngineHost, url: &str) {
        self.page.restore_same_document(&mut Bridge(host), url);
    }
    fn tick(&mut self, host: &mut dyn EngineHost, now: Instant) -> Option<Instant> {
        let next = self.page.tick(&mut Bridge(host), now);
        self.note_complete(host);
        next
    }
    fn paint(&mut self, host: &mut dyn EngineHost, _damage: &[p::Rect]) -> PaintOutput {
        let out = self.page.paint(&mut Bridge(host));
        if let Some((since, first)) = &mut self.timing
            && !*first
            && !out.list.items.is_empty()
        {
            *first = true;
            note(host, "primer pintado", *since);
        }
        self.note_complete(host);
        PaintOutput { list: out.list, scroll: out.scroll.map(|(dx, dy, a)| (dx, dy, rect(a))) }
    }
    fn memory_bytes(&self) -> usize {
        self.page.memory_bytes()
    }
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
        assert!(matches!(input(&p::InputEvent::Key { key: vk::TAB, scancode: 0, pressed: false, repeat: false, mods: m }), Some(e::InputEvent::KeyUp { key: e::Key::Tab, .. })));
        assert!(input(&p::InputEvent::ImeStart {}).is_none());
    }
}
