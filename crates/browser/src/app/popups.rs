//! Lo que las paginas abren: las navegaciones que piden (en su pestana, en otra o en otra ventana)
//! y las ventanas de `window.open`, que el navegador sigue para que se hablen (ver
//! `host::windows`).

use super::App;
use super::tab::{Entry, Transition, View};
use crate::host::{PageEvent, PageNavigation};
use rsm_net::Request;
use rsm_protocol::{Disposition, PopupFeatures};
use rsm_sys::window::{EventLoop, Rect};
use rsm_url::Url;

/// Alto aproximado de la interfaz sobre la pagina: el tamano que pide una ventana emergente es el
/// de la pagina.
const CHROME_HEIGHT: u32 = 90;
/// La ventana emergente sin medidas en alguno de los lados.
const POPUP_SIZE: (u32, u32) = (1200, 720);

impl App {
    /// Una navegacion que pide el documento de la pestana `from`; con `into`, en esa pestana sin
    /// mirar adonde decia.
    pub(super) fn page_navigate(&mut self, el: &EventLoop, from: (usize, usize), nav: PageNavigation, into: Option<(usize, usize)>) {
        let (w, t) = from;
        // Solo GET y POST con los tipos de un formulario: el renderer no elige otra cosa.
        let Some((method, ct, body)) = crate::host::broker::form_navigation(&nav.method, nav.content_type.as_deref(), nav.body.clone()) else {
            return;
        };
        let mut r = Request::navigate(nav.url.clone());
        // `form-action` del documento en cada redireccion del envio (ver `PageNavigation`).
        r.redirect_check = nav.form_check.clone();
        r.initiator = Some(nav.initiator.clone());
        (r.referrer, r.referrer_policy) = (Some(nav.referrer.clone()), nav.referrer_policy);
        r.user_activated = nav.user_gesture;
        // Una pulsacion vale para una sola navegacion con gesto, como en Chrome (el proceso
        // navegador da por buena cualquiera en los segundos siguientes): las demas de la
        // misma pulsacion, aunque abran otras pestanas, son de la pagina.
        let src = &mut self.windows[w].tabs[t];
        let (src_id, src_seq) = (src.id, src.input_seq);
        let gesture = nav.user_gesture && src.download_gesture != Some(src.input_seq);
        if gesture {
            src.download_gesture = Some(src.input_seq);
        }
        // Como las de sus marcos: la pagina pide desde la red de donde vino.
        r.initiator_address_space = self.windows[w].tabs[t].address_space;
        r.method = method;
        if let Some(b) = body {
            r.body = rsm_net::Body::from(b);
        }
        if let Some(ct) = &ct {
            r.headers.set("content-type", ct);
        }
        use Disposition as D;
        self.s.next_nav_gesture = Some(gesture);
        // Sin ninguna pulsacion en la pagina no hay a cual atribuirlo.
        self.s.next_nav_click = (src_seq > 0).then_some((src_id, src_seq));
        let incog = self.windows[w].incognito;
        match (into, nav.disposition) {
            (Some((w, t)), _) => self.navigate_replacing(w, t, &nav, r),
            (None, D::CurrentTab) => self.navigate_replacing(w, t, &nav, r),
            (None, D::NewForegroundTab | D::NewBackgroundTab) => {
                let nt = self.new_tab(w, t + 1, nav.disposition == D::NewForegroundTab);
                self.open_in(w, nt, &nav, r);
            }
            (None, D::NewWindow | D::NewPopup) => {
                if let Some(nw) = self.create_window(el, incog) {
                    let nt = self.new_tab(nw, 0, true);
                    self.open_in(nw, nt, &nav, r);
                }
            }
        }
        self.s.next_nav_gesture = None;
        self.s.next_nav_click = None;
    }

    fn navigate_replacing(&mut self, w: usize, t: usize, nav: &PageNavigation, r: Request) {
        self.navigate(w, t, nav.url.clone(), Transition::Link, Some(r));
        if let Some(n) = self.windows[w].tabs[t].nav.as_mut() {
            (n.replace, n.sandbox) = (nav.replace, nav.sandbox);
        }
    }

    /// Carga en la pestana recien creada `t` lo que pide un documento: hereda su `sandbox`.
    fn open_in(&mut self, w: usize, t: usize, nav: &PageNavigation, r: Request) {
        self.s.procs.sandbox_tab(self.windows[w].tabs[t].id, nav.sandbox);
        self.navigate(w, t, nav.url.clone(), Transition::Link, Some(r));
        if let Some(n) = self.windows[w].tabs[t].nav.as_mut() {
            n.sandbox = nav.sandbox;
        }
    }

    /// Lo que piden `window.open` y las ventanas que ya abrio.
    pub(super) fn script_window_event(&mut self, el: &EventLoop, from: (usize, usize), e: PageEvent) {
        match e {
            PageEvent::Window { window, nav, features, .. } => self.script_window(el, from, window, nav, features),
            PageEvent::CloseWindow { window, .. } => {
                if let Some((w, t)) = self.s.procs.window_tab(window).and_then(|id| self.find_tab(id)) {
                    let asker = self.windows[from.0].tabs[from.1].id;
                    if !self.window_leave_asks(w, t, asker, None) {
                        self.close_tab(w, t);
                    }
                }
            }
            // Con una pregunta nuestra a la vista ninguna pagina trae otra ventana delante.
            PageEvent::FocusWindow { window, .. } if !self.asking() => {
                if let Some((w, t)) = self.s.procs.window_tab(window).and_then(|id| self.find_tab(id)) {
                    self.activate_tab(w, t);
                    if !self.s.test {
                        self.windows[w].win.show(true);
                    }
                }
            }
            _ => {}
        }
    }

    /// Si alguna ventana ensena ahora una pregunta nuestra.
    fn asking(&self) -> bool {
        self.windows.iter().any(|x| x.tabs.get(x.active).is_some_and(|t| t.question().is_some()))
    }

    fn script_window(&mut self, el: &EventLoop, from: (usize, usize), window: u32, nav: Option<Box<PageNavigation>>, features: Option<PopupFeatures>) {
        // Ya tiene pestana: se navega.
        if let Some(tab) = self.s.procs.window_tab(window) {
            if let (Some(mut nav), Some(into)) = (nav, self.find_tab(tab)) {
                // Lo primero que carga sustituye al `about:blank` inicial.
                nav.replace |= self.windows[into.0].tabs[into.1].page.is_none();
                let asker = self.windows[from.0].tabs[from.1].id;
                if !self.window_leave_asks(into.0, into.1, asker, Some(&nav)) {
                    self.page_navigate(el, from, *nav, Some(into));
                }
            }
            return;
        }
        let (w, t) = from;
        // Con una pregunta nuestra a la vista no sale otra ventana, que podria taparla: va en una
        // pestana, detras si la pregunta es de esta. (Si la pregunta sale despues, al volver a su
        // ventana su plazo empieza de nuevo.)
        let in_front = self.windows[w].tabs.get(self.windows[w].active).is_none_or(|x| x.question().is_none());
        let at = match features.filter(|_| !self.asking()) {
            Some(f) => self.popup_window(el, w, f).map(|nw| (nw, self.new_tab(nw, 0, true))),
            None => Some((w, self.new_tab(w, t + 1, in_front))),
        };
        let Some((nw, nt)) = at else { return self.s.procs.window_closed(window) };
        let tab = self.windows[nw].tabs[nt].id;
        self.s.procs.bind_window(window, tab);
        // Como Chrome: quien conoce a quien la abrio estrena una copia de su `sessionStorage`. Se
        // copia al cargar, cuando ya ha llegado lo que se escribio justo antes de abrirla.
        if self.s.procs.window_has_opener(window) {
            self.windows[nw].tabs[nt].opener_storage = Some(self.windows[w].tabs[t].storage.clone());
        }
        match nav {
            Some(nav) => self.page_navigate(el, from, *nav, Some((nw, nt))),
            // `about:blank`: una pestana en blanco, sin documento.
            None => {
                let Ok(url) = Url::parse("about:blank") else { return };
                let entry = Entry { url, title: "about:blank".into(), favicon: None, post: false, doc: None, state: Default::default() };
                let tab = &mut self.windows[nw].tabs[nt];
                tab.commit_entry(entry, Transition::Link, false);
                tab.view = View::Blank;
                self.windows[nw].redraw();
            }
        }
    }

    /// Una ventana del tamano y en el sitio que pide la pagina, siempre entera dentro de la
    /// pantalla de quien la abre y con la barra de direcciones como las demas.
    fn popup_window(&mut self, el: &EventLoop, from: usize, f: PopupFeatures) -> Option<usize> {
        let incognito = self.windows[from].incognito;
        let area = self.windows[from].win.monitor_work_area();
        let usual = self.s.window_size;
        let width = f.width.unwrap_or(POPUP_SIZE.0).clamp(480, 4096);
        let height = f.height.unwrap_or(POPUP_SIZE.1).saturating_add(CHROME_HEIGHT).clamp(320, 4096);
        self.s.window_size = Some((width, height));
        let w = self.create_window(el, incognito);
        self.s.window_size = usual;
        let w = w?;
        let scale = self.windows[w].scale;
        let px = |v: i32| (v as f32 * scale) as i32;
        let win = &self.windows[w].win;
        let at = win.outer_rect();
        let to = place(area, at, f.left.map(px), f.top.map(px));
        if to != at {
            win.set_outer_rect(to);
        }
        Some(w)
    }
}

/// `at` movida adonde pide la pagina y, pida lo que pida, encogida y empujada hasta caber en
/// `area`.
fn place(area: Rect, at: Rect, left: Option<i32>, top: Option<i32>) -> Rect {
    let (width, height) = (at.width.min(area.width), at.height.min(area.height));
    let x = left.unwrap_or(at.x).clamp(area.x, area.x + (area.width - width));
    let y = top.unwrap_or(at.y).clamp(area.y, area.y + (area.height - height));
    Rect::new(x, y, width, height)
}

#[cfg(test)]
mod tests {
    use super::{Rect, place};

    /// Ni fuera de la pantalla ni mas grande que ella.
    #[test]
    fn a_popup_stays_on_the_screen() {
        let area = Rect::new(100, 0, 1000, 700);
        let at = Rect::new(200, 100, 500, 400);
        assert_eq!(place(area, at, None, None), at);
        assert_eq!(place(area, at, Some(-4000), Some(-4000)), Rect::new(100, 0, 500, 400));
        assert_eq!(place(area, at, Some(9000), Some(9000)), Rect::new(600, 300, 500, 400));
        assert_eq!(place(area, Rect::new(0, 0, 3000, 2000), Some(i32::MAX), None), area);
    }
}
