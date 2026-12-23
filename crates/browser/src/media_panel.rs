//! El panel multimedia de Windows: que ventana lo lleva, que ensena y lo que se pulsa en el. De
//! que pestana es lo decide el anfitrion (`Processes::media_panel`).

use crate::app::App;
use crate::strings as s;
use rsm_protocol::{MediaButton, PageId};
use rsm_sys::window::{PanelButton, PanelState};

impl App {
    /// Lo que el panel debe ensenar ahora, la ventana que lo lleva y el marco al que van sus
    /// botones. De una ventana de incognito, como Chrome, no se dice que suena.
    pub(crate) fn media_panel(&self) -> Option<(usize, PanelState, PageId)> {
        let windows = &self.windows;
        let source = self.s.procs.media_panel(|p| windows.iter().any(|w| w.tabs.iter().any(|t| t.page == Some(p))))?;
        let (w, t) = self.find_page(source.page)?;
        let info = source.info;
        let (title, artist, album) = if source.incognito {
            (s::MEDIA_INCOGNITO.get().to_string(), String::new(), String::new())
        } else if info.title.is_empty() {
            (crate::host::clean_shown(&self.windows[w].tabs[t].title()), info.artist, info.album)
        } else {
            (info.title, info.artist, info.album)
        };
        let state = PanelState {
            title,
            artist,
            album,
            playing: info.playing,
            next: info.next,
            previous: info.previous,
            seek: info.seek,
            duration_ms: info.duration_ms,
            position_ms: info.position_ms,
            rate_milli: info.rate_milli,
        };
        Some((w, state, source.frame))
    }

    /// Pone el panel al dia y atiende lo pulsado en el.
    pub(crate) fn media_panel_sync(&mut self) {
        let shown = self.media_panel();
        // En las pruebas no se toca el panel del sistema (`panel_medios` anota lo que iria), pero
        // las teclas multimedia se reparten como si estuviera puesto.
        if self.s.test {
            self.s.procs.set_system_media_keys(shown.is_some());
            return;
        }
        for (i, w) in self.windows.iter().enumerate() {
            let state = shown.as_ref().filter(|x| x.0 == i).map(|x| &x.1);
            let _ = w.win.set_media_panel(state);
        }
        // Con el panel puesto, Windows da las teclas multimedia al panel y ademas a la ventana con
        // el foco: como Chrome, solo actua el panel.
        self.s.procs.set_system_media_keys(self.windows.iter().any(|w| w.win.has_media_panel()));
        let pressed: Vec<PanelButton> = self.windows.iter().flat_map(|w| w.win.take_media_buttons()).collect();
        for b in pressed {
            self.media_button(b);
        }
    }

    /// Un boton del panel: va al marco que se esta ensenando.
    pub(crate) fn media_button(&mut self, b: PanelButton) {
        let Some((_, _, frame)) = self.media_panel() else { return };
        let (button, ms) = match b {
            PanelButton::Play => (MediaButton::Play, 0),
            PanelButton::Pause => (MediaButton::Pause, 0),
            PanelButton::Stop => (MediaButton::Stop, 0),
            PanelButton::Next => (MediaButton::Next, 0),
            PanelButton::Previous => (MediaButton::Previous, 0),
            PanelButton::SeekTo(ms) => (MediaButton::SeekTo, ms),
        };
        self.s.procs.media_button(frame, button, ms);
    }
}
