//! Vida de los scripts de un documento: cuando corren, que se hace con lo que piden y como
//! llegan sus cambios al resto del motor.
//!
//! Orden de un `tick`, que sigue el bucle de eventos de HTML: scripts bloqueantes que ya
//! tienen su codigo, avisos de carga de elementos (`load`, `error`), fin de transiciones y
//! animaciones, tareas y temporizadores dentro de un presupuesto, y, si toca fotograma,
//! `scroll`, `requestAnimationFrame`, `ResizeObserver` e `IntersectionObserver` con el layout
//! al dia. Lo que los scripts piden al exterior se atiende en [`Doc::drain`].
//!
//! Decisiones:
//! - La activacion de un clic (enlaces, envios, casillas, etiquetas, `<summary>`) la hace la
//!   ventana, que es quien conoce el orden que exige el estandar (la casilla cambia antes de
//!   que corran los oyentes y se deshace si cancelan). El motor no la repite.
//! - `beforeunload` lo pide el navegador, tambien para lo que empieza la pagina (ver
//!   `Doc::before_unload`): asi corre una vez, en el documento que se deja y en sus marcos, y
//!   el navegador decide si preguntar. El motor no lo dispara por su cuenta.
//! - Las hojas de estilo que anade un script van al final del orden de la cascada, no en su
//!   posicion del documento.
//!
//! No soportado: los scripts no esperan a las hojas de estilo pendientes; `scroll` solo se
//! avisa para el documento, no para cajas con desplazamiento propio; el aviso de validacion nativo no se muestra cuando el
//! envio lo inicia un clic (si el evento `invalid`).

use crate::clipboard::ClipboardOp;
use crate::hooks::DomEvent;
use crate::host::*;
use crate::input::Align;
use crate::limits::*;
use crate::page::{Doc, Fetch, Held};
use crate::script::{self, DocTime, Queue, align};
use crate::util::{collapse, trim};
use rsm_dom::NodeId;
use rsm_editing::point::byte_of;
use rsm_url::Url;
use rsm_webapi as w;
use std::collections::HashSet;
use std::time::{Duration, Instant};

/// Mensajes de consola que una pagina puede enviar de golpe y por segundo. El navegador
/// corta a los renderers que lo inundan a mensajes: aqui se descarta antes lo que sobra.
pub(crate) const CONSOLE_BURST: f32 = 200.0;
const CONSOLE_RATE: f32 = 50.0;
/// Tiempo que un `tick` dedica a tareas y temporizadores antes de ceder al pintado.
const TASK_SLICE: Duration = Duration::from_millis(12);
/// Separacion minima entre fotogramas de `requestAnimationFrame`.
const FRAME: Duration = Duration::from_millis(15);
/// Sin mas noticias de un gesto en este tiempo, ha terminado.
const SCROLL_SETTLE: Duration = Duration::from_millis(100);
/// Vueltas de la cola de peticiones de los scripts en una sola llamada.
const MAX_DRAIN_ROUNDS: usize = 32;

/// Lo que se lee de la ventana tras ejecutar su codigo, con el arbol aun prestado.
struct Changes {
    /// Controles cuyo valor o marca cambiaron los scripts.
    states: Vec<(NodeId, w::ControlState)>,
    /// Dialogos modales y popovers: el estado que cuenta lo lleva la ventana.
    modal: Vec<(u32, NodeId, rsm_css::StateFlags)>,
    selection: Option<((NodeId, u32), (NodeId, u32))>,
    time: DocTime,
}

impl Changes {
    fn read(s: &mut script::Script) -> Changes {
        let mut seen = HashSet::new();
        let changed = std::mem::take(&mut s.q.borrow_mut().controls);
        let changed: Vec<NodeId> = changed.into_iter().filter(|n| seen.insert(*n)).collect();
        let layer = rsm_css::StateFlags::MODAL.0 | rsm_css::StateFlags::POPOVER_OPEN.0;
        let mut modal: Vec<(u32, NodeId, rsm_css::StateFlags)> = changed
            .iter()
            .filter(|&&n| s.window.document().element(n).is_some_and(|e| e.is_html("dialog") || e.attr("popover").is_some()))
            .map(|&n| (s.window.layer_entry(n), n, rsm_css::StateFlags(s.window.element_state(n).0 & layer)))
            .collect();
        // En el orden en que entraron, que es el de pintado, no en el del primer cambio.
        modal.sort_by_key(|m| m.0);
        let states = changed.into_iter().filter_map(|n| Some((n, s.window.control_state(n)?))).collect();
        let selection = s.window.selection();
        Changes { states, modal, selection, time: s.clock_time() }
    }
}

impl Doc {
    /// Ejecuta `f` con la ventana de scripts, con el documento y la vista prestados. `None`
    /// si el documento no tiene scripts.
    pub(crate) fn js<R>(&mut self, f: impl FnOnce(&mut w::Window) -> R) -> Option<R> {
        // Lo generico es solo esto: el prestamo se compila una vez, no una por cada `f` (con 60,
        // eran 140 KB del ejecutable).
        let (mut f, mut out) = (Some(f), None);
        self.with_window(&mut |w| out = f.take().map(|f| f(w)));
        out
    }

    fn with_window(&mut self, f: &mut dyn FnMut(&mut w::Window)) {
        if !self.in_blank_frame() {
            return self.with_page_window(&[], f);
        }
        // Los scripts ven la pagina como es; la entrada va al documento en el que se estaba.
        let path = self.surface();
        self.with_page_window(&path, f);
        self.sink(&path);
    }

    /// [`Doc::with_window`] desde la pagina, con la entrada dirigida al final de `path`.
    fn with_page_window(&mut self, path: &[w::FrameStep], f: &mut dyn FnMut(&mut w::Window)) {
        self.about_to_run();
        let time = self.clock;
        let view = &mut self.view;
        let Some(changes) = self.dom.lend(|s| {
            s.set_clock(time);
            let loan = s.loan.clone();
            let held = s.hold_clock();
            view.lend(&loan, || {
                if path.is_empty() {
                    f(&mut s.window);
                } else if s.window.aim_frame(&path.iter().map(|p| (p.element, p.document)).collect::<Vec<_>>()) {
                    f(&mut s.window);
                    s.window.unaim_frame();
                }
            });
            s.release_clock(held);
            Changes::read(s)
        }) else {
            return;
        };
        self.apply(changes);
    }

    fn about_to_run(&mut self) {
        // Desde que la ventana puede ejecutar JS (scripts, manejadores, temporizadores), un
        // `<meta charset>` tardio ya no rehace el documento: repetiria sus efectos.
        if self.dom.scripted() {
            self.raw = None;
        }
    }

    /// Deja el documento y la vista prestados a la ventana mientras corre el codigo de otro
    /// documento de su agente, que puede leerlos y cambiarlos. Ver [`Doc::return_peer`].
    pub(crate) fn lend_peer(&mut self) {
        if !self.dom.scripted() || self.peer.is_some() {
            return;
        }
        self.about_to_run();
        let time = self.clock;
        let Some(s) = self.dom.script() else { return };
        s.set_clock(time);
        let loan = s.loan.clone();
        self.peer = Some(s.hold_clock());
        self.view.begin(&loan);
        self.dom.swap();
    }

    /// Recupera lo prestado con [`Doc::lend_peer`] y recoge lo que cambio.
    pub(crate) fn return_peer(&mut self) {
        let Some(held) = self.peer.take() else { return };
        self.dom.swap();
        let Some(s) = self.dom.script_mut() else { return };
        s.release_clock(held);
        let loan = s.loan.clone();
        self.view.end(&loan);
        let changes = self.dom.lend(Changes::read);
        if let Some(changes) = changes {
            self.apply(changes);
        }
    }

    /// Lleva al motor lo que los scripts cambiaron sin pasar por la cola.
    fn apply(&mut self, changes: Changes) {
        let Changes { states, modal, selection, time } = changes;
        // Con el reloj manual que avanza al leerlo, el documento sigue donde quedo.
        self.clock = time;
        self.pull_selection(selection);
        let doc = self.dom.doc();
        for (entry, n, flags) in modal {
            self.view.layer_changed(doc, n, flags, entry);
        }
        for (n, st) in states {
            self.view.mirror_control(doc, n, &st);
            if let Some((a, b, backward)) = st.selection {
                if let Some(c) = self.view.shared.forms.borrow_mut().get_mut(n).filter(|c| c.kind.is_text()) {
                    let (a, b) = (byte_of(c.edit.text(), a), byte_of(c.edit.text(), b));
                    c.edit.select(if backward { b..a } else { a..b });
                    self.input.field_synced = Some((n, c.edit.selection(), backward));
                }
                self.view.canvas.stale = true;
            }
        }
    }

    /// Devuelve la vida a una ventana apartada porque su marco se quito (ver `rsm-webapi`).
    pub(crate) fn revive(&mut self) {
        if let Some(s) = self.dom.script_mut() {
            s.window.revive();
        }
    }

    /// Saca su ventana del agente: se queda con el arbol y devuelve el runtime.
    pub(crate) fn retire(&mut self, agent: &mut w::Agent) {
        if !self.dom.script().is_some_and(|s| s.window.is_shared()) {
            return;
        }
        self.dom.swap();
        if let Some(s) = self.dom.script_mut() {
            s.window.retire();
            s.window.unlend(agent);
        }
    }

    /// Valor de un control tal como debe verlo un script tras un cambio del usuario.
    fn user_value(&self, n: NodeId) -> Option<String> {
        use crate::forms::Kind;
        let doc = self.dom.doc();
        let forms = self.view.shared.forms.borrow();
        match forms.kind(n)? {
            k if k.is_text() || matches!(k, Kind::Range | Kind::Color) => Some(forms.value(doc, n)),
            Kind::Select => {
                let list = crate::forms::choices(doc, n);
                let first = forms.selected(doc, n, &list).first().and_then(|i| list.get(*i)).map(|c| c.node)?;
                Some(doc.attr(first, "value").map_or_else(|| collapse(&doc.text_content(first)), str::to_string))
            }
            _ => None,
        }
    }

    /// Seleccion de un campo de texto en unidades UTF-16: (inicio, fin, hacia atras).
    fn field_selection(&self, n: NodeId) -> Option<(u32, u32, bool)> {
        let forms = self.view.shared.forms.borrow();
        let c = forms.get(n).filter(|c| c.kind.is_text())?;
        let s = c.edit.selection();
        let units = |byte: usize| c.edit.text()[..byte].encode_utf16().count() as u32;
        Some((units(s.start), units(s.end), c.edit.caret < c.edit.anchor))
    }

    /// Manda a la ventana el cursor del campo con el foco, si el usuario lo movio.
    pub(crate) fn push_field_selection(&mut self) {
        if !self.dom.scripted() {
            return;
        }
        let Some(n) = self.view.ui.focus else { return };
        let Some((a, b, backward)) = self.field_selection(n) else { return };
        let now = self.view.shared.forms.borrow().get(n).map(|c| (n, c.edit.selection(), backward));
        if self.input.field_synced != now {
            self.input.field_synced = now;
            self.js(move |w| w.set_field_selection(n, a, b, backward));
        }
    }

    /// Ofrece un evento a los scripts. `false` si cancelaron la accion por defecto, o si ya
    /// la ejecuto la ventana (la activacion de un clic).
    pub(crate) fn dispatch(&mut self, target: NodeId, event: DomEvent) -> bool {
        if !self.dom.scripted() {
            return true;
        }
        let (mods, left) = (self.input.mods, self.input.left);
        // Lo que el usuario escribio o eligio tiene que estar en la ventana antes del aviso.
        if matches!(event, DomEvent::Simple("input") | DomEvent::Input(_))
            && let Some(v) = self.user_value(target)
        {
            // El cursor, con el valor: fijar el valor lo lleva al final.
            let selection = self.field_selection(target);
            self.js(move |w| {
                w.set_control_value(target, &v);
                if let Some((a, b, backward)) = selection {
                    w.set_field_selection(target, a, b, backward);
                }
            });
        }
        let mut target = target;
        let pointer = match &event {
            DomEvent::Mouse { kind: "mousedown", x, y, button, clicks } => {
                Some(DomEvent::Mouse { kind: "pointerdown", x: *x, y: *y, button: *button, clicks: *clicks })
            }
            DomEvent::Mouse { kind: "mouseup", x, y, button, clicks } => {
                Some(DomEvent::Mouse { kind: "pointerup", x: *x, y: *y, button: *button, clicks: *clicks })
            }
            DomEvent::Mouse { kind: "mousemove", x, y, button, clicks } => {
                Some(DomEvent::Mouse { kind: "pointermove", x: *x, y: *y, button: *button, clicks: *clicks })
            }
            _ => None,
        };
        let mut released = None;
        if let Some(p) = pointer {
            let ev = script::moved(script::trusted(&p, mods, left), self.input.movement);
            // Quien tenga la captura del puntero recibe este y los del raton.
            target = self.capture(ev.clone(), false).unwrap_or(target);
            if matches!(p, DomEvent::Mouse { kind: "pointerup", .. }) {
                released = Some(ev.clone());
            }
            self.js(move |w| w.dispatch_event(Some(target), ev));
        }
        let click = matches!(event, DomEvent::Mouse { kind: "click", .. });
        let ev = script::moved(script::trusted(&event, mods, left), self.input.movement);
        let go = self.js(move |w| w.dispatch_event(Some(target), ev)).unwrap_or(true);
        // El `<summary>` que pone el navegador no es un elemento: la ventana no sabe que se pulso.
        if click && go && self.on_default_summary(target) {
            self.js(move |w| w.toggle_details(target));
        }
        // Tras `pointerup` la captura se suelta sola; el clic va a quien la tenia.
        if let Some(ev) = released {
            self.input.click_captured = self.input.captured;
            self.capture(ev, true);
        }
        go && !click
    }

    /// Aplica la captura del puntero que pidio la pagina antes de un evento de puntero (ver
    /// `Window::pointer_capture`) y devuelve quien la tiene.
    pub(crate) fn capture(&mut self, event: w::TrustedEvent, release: bool) -> Option<NodeId> {
        if !self.dom.scripted() {
            return None;
        }
        self.input.captured = self.js(move |w| w.pointer_capture(event, release)).flatten();
        self.input.captured
    }

    /// Avisa a los scripts de que el raton paso de un elemento a otro.
    /// Con `moved`, ademas el `mousemove`.
    pub(crate) fn hover_events(&mut self, new: Option<NodeId>, x: f32, y: f32, moved: bool) {
        if !self.dom.scripted() {
            return;
        }
        let old = self.input.over;
        if old != new {
            self.input.over = new;
            // Por el arbol aplanado (desde dentro de una sombra se sigue por el anfitrion) y hasta el
            // documento, que tambien recibe el entrar y el salir de la ventana.
            let chain = |d: &Doc, n: Option<NodeId>| -> Vec<NodeId> {
                let doc = d.dom.doc();
                let up = |&x: &NodeId| doc.flat_parent(x).or_else(|| doc.shadow_including_parent(x));
                std::iter::successors(n, up).filter(|&n| n == doc.root() || doc.element(n).is_some()).take(64).collect()
            };
            let (was, now) = (chain(self, old), chain(self, new));
            // Como en Chrome, primero todos los de puntero y despues los del raton.
            for [out, leave, over, enter] in
                [["pointerout", "pointerleave", "pointerover", "pointerenter"], ["mouseout", "mouseleave", "mouseover", "mouseenter"]]
            {
                if let Some(o) = old.filter(|o| self.dom.doc().is_connected(*o)) {
                    self.dispatch(o, DomEvent::Hover { kind: out, x, y, related: new });
                    for n in was.iter().filter(|n| !now.contains(n)) {
                        self.dispatch(*n, DomEvent::Hover { kind: leave, x, y, related: new });
                    }
                }
                if let Some(n) = new {
                    self.dispatch(n, DomEvent::Hover { kind: over, x, y, related: old });
                    for n in now.iter().rev().filter(|n| !was.contains(n)) {
                        self.dispatch(*n, DomEvent::Hover { kind: enter, x, y, related: old });
                    }
                }
            }
        }
        if let Some(n) = new.filter(|_| moved) {
            self.dispatch(n, DomEvent::Mouse { kind: "mousemove", x, y, button: 0, clicks: 0 });
        }
    }

    /// El foco pasa a `n` por una accion del usuario: lo decide la ventana, con sus eventos.
    /// Devuelve el elemento que lo tiene al final (un oyente pudo moverlo).
    pub(crate) fn script_focus(&mut self, n: Option<NodeId>) -> Option<NodeId> {
        self.js(move |w| {
            w.set_focus(n);
            w.focused()
        })
        .unwrap_or(n)
    }

    /// `beforeunload` antes de que el navegador deje el documento: sus oyentes tienen
    /// [`UNLOAD_BUDGET`]. Verdadero si piden confirmar la salida. Lo que intentan entonces (ventanas,
    /// navegaciones y recorridos del historial), como en Chrome, no sale.
    pub(crate) fn before_unload(&mut self, host: &mut dyn Host) -> bool {
        let Some(q) = self.dom.script().map(|s| s.q.clone()) else { return false };
        let mark = {
            let q = q.borrow();
            (q.navigations.len(), q.window_navs.len(), q.go.len(), q.reload, q.messages.len(), q.history_commands.len(), q.blank_navigations.len())
        };
        let wants = self.js(|w| w.before_unload_within(UNLOAD_BUDGET));
        let mut q = q.borrow_mut();
        q.navigations.truncate(mark.0);
        q.blank_navigations.truncate(mark.6);
        q.window_navs.truncate(mark.1);
        q.go.truncate(mark.2);
        q.reload = mark.3;
        let mut at = 0;
        q.messages.retain(|m| {
            at += 1;
            at <= mark.4 || !matches!(m, script::Outgoing::Op(w::WindowOp::Open { .. }))
        });
        q.history_commands.truncate(mark.5);
        drop(q);
        self.drain(host);
        wants.unwrap_or(false)
    }

    /// Tiene oyentes de `beforeunload`.
    pub(crate) fn has_before_unload_listeners(&self) -> bool {
        self.dom.script().is_some_and(|s| s.window.has_before_unload_listeners())
    }

    /// `pagehide`, `visibilitychange` y `unload` antes de descartar el documento.
    pub(crate) fn unload(&mut self, host: &mut dyn Host) {
        if !self.dom.scripted() {
            return;
        }
        // `beforeunload` ya llego al empezar la navegacion (si la empezo la pagina).
        let pagehide = !self.hid;
        self.js(|w| w.unload(UNLOAD_BUDGET, pagehide));
        // De lo que pidieron al irse solo sale la consola y lo que pidieron que saliera aun asi
        // (`sendBeacon`, `fetch` con `keepalive`), sin respuesta: el documento ya no esta. El
        // navegador lo acepta del documento recien retirado hasta su tope (64 KiB, 16).
        if let Some(q) = self.dom.script().map(|s| s.q.borrow_mut().take()) {
            self.console(host, q.console, q.console_dropped);
            let (mut n, mut bytes) = (0, 0);
            let fetches = q.stops.into_iter().flat_map(|s| s.fetches).chain(q.fetches);
            for (_, r, _) in fetches.filter(|(_, r, _)| r.keepalive) {
                let size = r.body.as_ref().map_or(0, |b| b.len());
                if n == KEEPALIVE_REQUESTS {
                    break;
                }
                // La que no cabe falla sola; las siguientes pueden caber.
                if bytes + size > KEEPALIVE_BYTES {
                    continue;
                }
                if Url::parse(&r.url).is_ok_and(|u| crate::view::allowed(&u) && matches!(u.scheme(), "http" | "https")) {
                    (n, bytes) = (n + 1, bytes + size);
                    host.fetch_keepalive(script::fetch_request(&r), r.csp_src.clone());
                }
            }
        }
    }

    /// El parser esperaba a un script externo o a las hojas de delante: si ya estan, lo ejecuta
    /// y sigue.
    pub(crate) fn resume(&mut self, host: &mut dyn Host) {
        if !self.blocked || self.scripts_held() {
            return;
        }
        match self.held.take() {
            Some(Held::Script(node)) => {
                self.blocked = false;
                if !self.parser_script(host, node) {
                    self.pump_more(host);
                }
                return;
            }
            Some(Held::End) => {
                self.blocked = false;
                return self.parse_done(host);
            }
            None => {}
        }
        let ready = self.dom.script().is_none_or(|s| s.window.blocking_script_ready() || !s.window.has_blocking_script());
        if !ready {
            return;
        }
        self.js(|w| w.run_blocking_script());
        self.drain(host);
        if self.dom.script().is_some_and(|s| s.window.has_blocking_script()) {
            // Escribio a su vez otro script externo.
            self.open_scripts += 1;
            return;
        }
        self.blocked = false;
        for _ in 0..=std::mem::take(&mut self.open_scripts) {
            self.dom.script_finished();
        }
        self.pump_more(host);
    }

    /// Proximo instante en el que los scripts tienen trabajo.
    pub(crate) fn script_wakeup(&self, now: Instant) -> Option<Instant> {
        let s = self.dom.script()?;
        // `drain` da como mucho `MAX_DRAIN_ROUNDS` vueltas: lo que quede en la cola (una ristra de
        // scripts ya llegados, donde ejecutar uno pide el siguiente) sigue en la vuelta inmediata.
        if !self.loads.is_empty() || !self.view.anims.events.is_empty() || !s.q.borrow().is_idle() {
            return Some(now);
        }
        let at = s.window.next_wakeup().map(|ms| if ms <= 0.0 { now } else { s.instant(ms).max(now) });
        // Un fotograma pendiente lo pide `request_frame`; aqui solo la espera minima. Los
        // callbacks de reposo y los observadores nuevos tambien corren en el fotograma. Sin verse
        // (pestana de fondo, marco con `display: none`) no hay fotogramas: pedir despertar
        // dejaba el renderer dando vueltas sin parar (el marco oculto de anuncios de YouTube con
        // `requestAnimationFrame` pendiente: 9 s de CPU en 24).
        // Tambien un cambio de geometria que los observadores aun no han visto, llegado despues
        // del ultimo fotograma: sin esto esperaba a la siguiente actividad de la pagina. Con el
        // pintado retenido no hay fotogramas que pedir.
        let unseen = self.observers && (self.view.geometry_pending() || self.view.geometry_key(self.dom.doc()) != self.observed) && !self.paint_blocked(now);
        let wants = unseen || s.window.wants_animation_frame() || s.window.wants_idle() || s.window.has_new_observations();
        let frame = (wants && self.view.env.visible).then(|| self.frame_at.map_or(now, |f| (f + FRAME).max(now)));
        [at, frame].into_iter().flatten().min()
    }

    /// Como en Chrome, donde cada novedad de un reproductor es una tarea mas de la cola: los
    /// eventos que los elementos ya tenian pendientes se entregan antes de que su estado vuelva a
    /// cambiar, para que `readyState` sea en cada uno el de cuando se lanzo.
    pub(crate) fn deliver_media_events(&mut self, host: &mut dyn Host) {
        if !self.dom.scripted() {
            return;
        }
        self.media_flush(host);
        // Sin limite de tiempo: en un equipo cargado cambiaria lo que ve la pagina. Solo lo que
        // ya estaba en cola: una pagina que en `pause` reproduce y en `play` pausa encola siempre
        // otro, y esos esperan a la siguiente vuelta.
        let undelivered = |d: &Self| d.dom.script().map_or(0, |s| s.window.media_undelivered());
        for _ in 0..undelivered(self) {
            if undelivered(self) == 0 || self.js(|w| w.run_tasks(1)).unwrap_or(0) == 0 {
                break;
            }
            self.drain(host);
            self.resume(host);
        }
    }

    /// Tareas, temporizadores y, si toca, el fotograma de los scripts.
    pub(crate) fn run_scripts(&mut self, host: &mut dyn Host, now: Instant) {
        if !self.dom.scripted() {
            return;
        }
        for (n, ok) in std::mem::take(&mut self.loads) {
            if self.dom.doc().get(n).is_some() {
                self.js(move |w| w.element_loaded(n, ok));
            }
        }
        // Las promesas `finished` de las animaciones que un script tiene en la mano se resuelven
        // antes que los eventos de CSS.
        if !self.view.anims.events.is_empty() {
            self.js(|w| w.update_css_animations());
        }
        for e in std::mem::take(&mut self.view.anims.events) {
            if self.dom.doc().is_connected(e.node) {
                self.dispatch(e.node, DomEvent::Anim { kind: e.kind, name: e.name, elapsed: e.elapsed, pseudo: e.pseudo, id: e.id });
            }
        }
        self.drain(host);
        let started = Instant::now();
        // Mirar si hay tareas no ejecuta nada: sin ninguna, el documento conserva lo que hace
        // falta para rehacerse con un `<meta charset>` tardio (ver `Doc::js`). Si no, que se
        // rehiciera o no dependeria de si un `tick` cayo antes de que llegaran los datos.
        let raw = self.raw.take();
        let mut ran = false;
        while self.js(|w| w.run_tasks(1)).unwrap_or(0) > 0 {
            ran = true;
            self.drain(host);
            self.resume(host);
            if started.elapsed() >= TASK_SLICE {
                break;
            }
        }
        if !ran {
            self.raw = raw;
        }
        let due = self.frame_at.is_none_or(|f| now >= f + FRAME);
        // Mientras el primer pintado espera a las hojas no hay "actualizar el renderizado": un
        // layout del documento sin estilos se tiraria al llegar la hoja.
        if self.view.env.visible && due && !self.paint_blocked(now) {
            self.frame(host, now);
        }
        if self.dom.script().is_some_and(|s| s.window.wants_animation_frame()) {
            host.request_frame();
        }
    }

    /// Lo que acaba de grabarse para pintar: a `performance` le interesa lo que aparece por
    /// primera vez y lo que se mueve.
    pub(crate) fn observe_paint(&mut self, host: &mut dyn Host) {
        if !self.dom.scripted() {
            return;
        }
        let Some(report) = self.watch.observe(&self.view, self.dom.doc()) else { return };
        if report.painted.is_none() && report.shift.is_none() {
            return;
        }
        // Anotar entradas no ejecuta nada de la pagina: un `<meta charset>` tardio aun puede
        // rehacer el documento.
        let raw = self.raw.take();
        if let Some((any, contentful, content)) = report.painted {
            self.js(move |w| w.perf_painted(any, contentful, content));
        }
        if let Some((value, moved)) = report.shift {
            self.js(move |w| w.perf_layout_shift(value, moved));
        }
        self.raw = raw;
        self.drain(host);
        // Las entradas llegan a los observadores en una tarea.
        host.request_frame();
    }

    /// Paso de "actualizar el renderizado" para los scripts.
    fn frame(&mut self, host: &mut dyn Host, now: Instant) {
        self.frame_at = Some(now);
        let scroll = self.view.root_scroll(self.dom.doc());
        // Ir y volver en la misma tarea tambien cuenta (Chrome).
        if std::mem::take(&mut self.view.root_scripted) || scroll != self.scroll_seen {
            self.scroll_seen = scroll;
            let root = self.dom.doc().root();
            self.dispatch(root, DomEvent::Simple("scroll"));
            self.expect_scroll_end(root);
        }
        self.box_scrolls(now);
        self.frame_scrolls(now);
        // Lo que un manejador volvio a mover, y los `scrollend` que esperan, van en el siguiente.
        if !self.view.moved_boxes.is_empty() || !self.view.scroll_ends.is_empty() || self.view.frames.values().any(|f| f.1.frames_moved()) {
            host.request_frame();
        }
        let Some(s) = self.dom.script() else { return };
        let ms = s.now_ms();
        self.video_frame_callbacks(ms);
        self.drain(host);
        let Some(s) = self.dom.script() else { return };
        if s.window.wants_animation_frame() {
            let ms = s.now_ms();
            self.js(move |w| w.run_animation_frame(ms));
            self.drain(host);
        }
        // Los observadores solo pueden tener novedades si hubo una pasada de layout (tambien sin
        // estilos recalculados: un nodo quitado, un texto mas largo) o un desplazamiento, o si hay
        // objetivos nuevos.
        let at = self.now();
        self.view.flush(self.dom.doc(), at);
        let seen = self.view.geometry_key(self.dom.doc());
        let fresh = self.dom.script().is_some_and(|s| s.window.has_new_observations());
        self.observers |= fresh;
        if seen != self.observed || fresh {
            self.observed = seen;
            self.view.observer_passes += 1;
            self.js(|w| {
                w.run_resize_observers();
                w.run_intersection_observers();
            });
            self.drain(host);
        }
        // Con tareas esperando no hay reposo, pero un `timeout` vencido corre igual (como Chrome).
        let idle = self.dom.script().is_some_and(|s| s.window.next_wakeup() != Some(0.0));
        if idle || self.dom.script().is_some_and(|s| s.window.wants_idle()) {
            let deadline = self.dom.script().map_or(0.0, |s| s.now_ms() + if idle { 10.0 } else { 0.0 });
            self.js(move |w| w.run_idle_callbacks(deadline));
            self.drain(host);
        }
        // Los sucesos del usuario esperan este paso para saber cuanto tardo su respuesta.
        if std::mem::take(&mut self.input_waiting) {
            self.js(|w| w.perf_presented());
            self.drain(host);
        }
    }

    fn console(&mut self, host: &mut dyn Host, lines: Vec<(ConsoleLevel, String, String, u32)>, mut dropped: u32) {
        let now = self.now();
        let (at, left) = self.console_quota;
        let mut left = (left + now.saturating_duration_since(at).as_secs_f32() * CONSOLE_RATE).min(CONSOLE_BURST);
        for (level, message, source, line) in lines {
            if left < 1.0 {
                dropped += 1;
                continue;
            }
            left -= 1.0;
            host.console(level, &message, &source, line);
        }
        if dropped > 0 && left >= 1.0 {
            left -= 1.0;
            host.console(ConsoleLevel::Warn, &format!("{dropped} console messages were dropped: the page logs too fast."), "", 0);
        }
        self.console_quota = (now, left);
    }

    /// Atiende lo que los scripts pidieron: red, navegacion, consola, titulo y los recursos
    /// de los elementos que tocaron.
    pub(crate) fn drain(&mut self, host: &mut dyn Host) {
        if self.draining || !self.dom.scripted() {
            return;
        }
        self.draining = true;
        for _ in 0..MAX_DRAIN_ROUNDS {
            let Some(q) = self.dom.script().map(|s| s.q.borrow_mut().take()) else { break };
            if q.is_idle() {
                break;
            }
            self.serve(host, q);
        }
        self.draining = false;
    }

    fn serve(&mut self, host: &mut dyn Host, mut q: Queue) {
        for earlier in std::mem::take(&mut q.stops) {
            self.serve(host, earlier);
            self.stop_loading(host);
        }
        // Antes que nada: la politica de un `<meta>` rige tambien lo que se pidio en este turno
        // (en Chrome las cargas salen despues de que el script acabe).
        if !q.csp.is_empty() {
            self.add_meta_csp(host, &q.csp);
        }
        // La cancelacion de un recorrido, o el que se aplazo y ya se hizo, salen antes que nada: el
        // titulo y lo que la pagina cambie despues son de la entrada en la que queda.
        let first = |c: &w::HistoryCommand| matches!(c, w::HistoryCommand::CancelTraverse { .. } | w::HistoryCommand::Traversed { .. });
        let (moves, commands): (Vec<_>, Vec<_>) = q.history_commands.into_iter().partition(first);
        for command in moves {
            match command {
                w::HistoryCommand::Traversed { url, index } => {
                    if let Ok(u) = Url::parse(&url) {
                        self.enter_entry(index, u);
                    }
                }
                command => host.history_command(command),
            }
        }
        // Cada titulo es de la entrada en la que se puso: el de antes de una entrada nueva sale
        // delante de ella, y el de despues, detras de todas (el navegador lo copia a la nueva).
        let mut titles = q.history_titles.into_iter().peekable();
        for (i, update) in q.history.iter().enumerate() {
            if let Some((_, t)) = titles.next_if(|(at, _)| *at == i) {
                self.tell_title(host, collapse(&t));
            }
            if Url::parse(&update.url).is_ok() {
                // Donde quedo la que se deja, antes de que deje de ser la actual.
                if let Some((x, y)) = update.left_at.filter(|_| self.restore_scroll.is_none()) {
                    host.scroll_position(x, y);
                }
                host.same_document_navigation(update);
            }
        }
        // La nueva nace con lo de la anterior: se dice donde esta el documento ahora.
        if q.history.iter().any(|u| u.left_at.is_some()) && self.restore_scroll.is_none() {
            let (x, y) = self.view.root_scroll(self.dom.doc());
            host.scroll_position(x, y);
        }
        self.console(host, q.console, q.console_dropped);
        if let Some(t) = &q.title {
            self.tell_title(host, collapse(t));
        }
        if q.frame {
            host.request_frame();
        }
        // Antes que los marcos: quien salio de la pantalla completa la deja antes de irse.
        for frame in q.frame_exits {
            host.frame_fullscreen_exit(frame);
        }
        for frame in q.frames_removed {
            self.frame_removed(host, frame);
        }
        for (id, on) in q.fullscreen {
            host.fullscreen(id, on);
        }
        for (id, on, unadjusted) in q.pointer_lock {
            host.pointer_lock(id, on, unadjusted);
        }
        for op in q.clipboard {
            match op {
                ClipboardOp::Write(request, data) => host.clipboard_write(0, request, data),
                ClipboardOp::Read(request, image) => host.clipboard_read(request, image),
            }
        }
        if q.focus.is_some() {
            self.view.popup = None;
            self.show_caret();
        }
        // Lienzos WebGL que muestran una capa del anfitrion (o la dejan): cambia la lista.
        if !q.canvas_layers.is_empty() {
            let mut map = self.view.shared.gl_layers.borrow_mut();
            for (n, layer) in q.canvas_layers {
                match layer {
                    Some(l) => map.insert(n, l),
                    None => map.remove(&n),
                };
            }
            drop(map);
            self.view.canvas.stale = true;
        }
        // Lienzos redibujados: solo cambia su imagen en la lista grabada.
        if !q.canvases.is_empty() {
            let mut map = self.view.shared.canvases.borrow_mut();
            for (n, frame) in q.canvases {
                match frame.and_then(|f| crate::canvas2d::image_of(&f)) {
                    Some(img) => map.insert(n, img),
                    None => map.remove(&n),
                };
            }
            drop(map);
            self.view.canvas.stale = true;
        }
        // Recursos de los elementos nuevos o cambiados.
        for (n, forced) in q.images {
            // Varios cambios seguidos del mismo elemento son una sola carga.
            let dirty = self.view.shared.dirty_images.borrow().contains(&n);
            if self.dom.doc().get(n).is_some() && (dirty || !forced) {
                self.picture(host, n, forced);
            }
        }
        self.style_attrs(host, q.style_attrs);
        // Antes que los recursos: asi un `src` nuevo navega una sola vez.
        for (n, srcdoc) in q.sources_set {
            self.frame_source_set(host, n, if srcdoc { "srcdoc" } else { "src" });
        }
        self.resources(host, &q.resources);
        self.texts(host, &q.texts);
        // Despues de las cargas de `src` y `srcdoc` (cada una lleva el que habia al pedirla) y
        // antes de las navegaciones de `location`, que usan el que el navegador tenga.
        for n in q.sandboxes_set {
            self.frame_sandbox_set(host, n);
        }
        if q.removed {
            self.sweep_pictures(self.now(), true);
            self.prune_sheets();
            self.sweep_frames(host);
        }
        for (n, to) in q.reveal {
            if self.dom.doc().is_connected(n) {
                self.flush();
                self.reveal(n, to);
            }
        }
        if q.blank {
            for load in self.js(|w| w.blank_loads()).unwrap_or_default() {
                self.blank_load(host, load);
            }
        }
        // Red.
        for (sid, r, worker) in q.fetches {
            self.script_fetch(host, sid, r, worker);
        }
        for op in q.ws {
            match op {
                script::WsOp::Open(id, r) => host.ws_open(id as u32, r.worker, &r.url, &r.protocols),
                script::WsOp::Send(id, d) => match d {
                    w::WsData::Text(s) => host.ws_send(id as u32, false, s.into_bytes()),
                    w::WsData::Binary(b) => host.ws_send(id as u32, true, b),
                },
                script::WsOp::Close(id, code, reason) => host.ws_close(id as u32, code, &reason),
                script::WsOp::Abort(id) => host.ws_abort(id as u32),
            }
        }
        for (sid, bytes) in q.reads {
            let id = self.fetches.iter().find(|(_, f)| matches!(f, Fetch::Script(s, ..) if *s == sid)).map(|(id, _)| *id);
            if let Some(id) = id.filter(|&id| id < RequestId::MAX / 2) {
                host.net_read(id, bytes);
            }
        }
        for sid in q.aborts {
            let of = |f: &Fetch| matches!(f, Fetch::Script(s, ..) if *s == sid);
            let id = self.fetches.iter().find(|(_, f)| of(f)).map(|(id, _)| *id);
            if let Some(id) = id {
                self.fetches.remove(&id);
                if id < RequestId::MAX / 2 {
                    host.cancel_fetch(id);
                }
                // Su sitio queda libre: sin esto, lo que esperaba turno no salia hasta que
                // terminase otra peticion, y si se abortaban todas, nunca.
                self.next_queued(host);
                self.resume(host);
                self.report(host);
            } else {
                // Aun esperaba turno: no llega a salir.
                self.queue.retain(|q| !of(&q.1));
            }
        }
        // Historial y navegacion.
        for update in q.history {
            let Ok(u) = Url::parse(&update.url) else { continue };
            self.record_same_document(&update);
            if !self.base_set {
                self.view.set_base(&u);
                self.base = u.clone();
            }
            // Solo una navegacion a un fragmento mueve la vista (`pushState` no).
            if update.scroll && u != self.url {
                self.go_to_fragment(&u);
            }
            self.url = u;
        }
        for command in commands {
            match command {
                w::HistoryCommand::Scroll(how) => self.history_scroll(how),
                command => host.history_command(command),
            }
        }
        for d in q.go {
            host.history_go(d);
        }
        // Lo pedido antes de abrir una ventana sale antes: la pulsacion es suya.
        let mut navigations = q.navigations;
        let first = q.navigations_first.unwrap_or(0).min(navigations.len());
        self.send_navigations(host, navigations.drain(..first).collect());
        for m in q.messages {
            match m {
                script::Outgoing::Window(target, origin, data, ports) => host.post_message(target, &origin, data, ports),
                script::Outgoing::Port(port, data, ports) => host.port_message(port, data, ports),
                script::Outgoing::Close(port) => host.port_close(port),
                script::Outgoing::SharedWorker(request) => host.shared_worker(*request),
                script::Outgoing::SharedWorkerClosed(failed) => host.shared_worker_closed(failed),
                script::Outgoing::ServiceWorker(ctx, data) => host.sw_send(ctx, data),
                script::Outgoing::Focus(node) => self.focus_wanted(host, node),
                script::Outgoing::Op(op) => {
                    let noreferrer = matches!(op, w::WindowOp::Open { noreferrer: true, .. });
                    host.window_op(op, if noreferrer { Some(ReferrerPolicy::NoReferrer) } else { self.policy });
                }
            }
        }
        for (ctx, data) in q.idb {
            host.idb_send(ctx, data);
        }
        for (ctx, data) in q.cache {
            host.cache_send(ctx, data);
        }
        for (ctx, op) in q.coord {
            host.coord_send(ctx, op);
        }
        for op in q.credentials {
            host.credentials_send(op);
        }
        for op in q.capture {
            host.capture_send(op);
        }
        for op in q.devices {
            host.device_send(op);
        }
        for (target, url, replace, user_gesture) in q.window_navs {
            let req = NavigationRequest {
                url,
                method: "GET",
                body: None,
                files: Vec::new(),
                content_type: None,
                disposition: Disposition::CurrentTab,
                user_gesture,
                replace,
                form: false,
                opener: false,
                referrer_policy: self.policy,
            };
            host.navigate_frame(Some(target), "", req);
        }
        if q.reload {
            host.reload();
        }
        for form in q.submitted {
            if self.dom.doc().get(form).is_some() {
                self.report_submission(host, form);
            }
        }
        self.send_navigations(host, navigations);
        for n in q.blank_navigations {
            self.send_blank_navigation(host, n);
        }
        for (chain, node, block) in q.blank_reveals {
            self.reveal_in_frame(&chain, node, align(&block));
        }
        if q.scrolled {
            self.view.canvas.stale = true;
            host.request_frame();
        }
    }

    /// La disposicion de una navegacion que pide un script o un gesto, por las teclas pulsadas.
    fn disposition(&self, user_gesture: bool, blank: bool) -> Disposition {
        let mods = self.input.mods;
        if user_gesture && mods.ctrl {
            Disposition::BackgroundTab
        } else if user_gesture && mods.shift {
            Disposition::NewWindow
        } else if !blank {
            Disposition::CurrentTab
        } else {
            Disposition::ForegroundTab
        }
    }

    /// Una navegacion pedida desde el documento en blanco de un marco: se resuelve desde su
    /// sitio, con lo que le deja su `sandbox`, y sale como de esta pagina.
    fn send_blank_navigation(&mut self, host: &mut dyn Host, n: w::BlankNavigation) {
        let w::BlankNavigation { request, frame, depth, rel, referrer_policy, sandbox, background } = n;
        let target = trim(&request.target);
        let has = |want: &str| rel.split_ascii_whitespace().any(|t| t.eq_ignore_ascii_case(want));
        let may_top = sandbox.top || (sandbox.top_by_user && request.user_gesture);
        // Destino: el marco `frame` (`None`) o lo que diga `go`.
        let to = if target == "_self" {
            (depth == 0).then_some(None)
        } else if target.eq_ignore_ascii_case("_parent") {
            match depth {
                // Su padre es esta pagina: con `sandbox` solo si es la pestana y puede navegarla.
                0 => (!sandbox.sandboxed || (!self.view.env.subframe && may_top)).then_some(Some("_self")),
                1 => (!sandbox.sandboxed).then_some(None),
                _ => None,
            }
        } else if target.eq_ignore_ascii_case("_top") {
            (!sandbox.sandboxed || may_top).then_some(Some("_top"))
        } else if target.eq_ignore_ascii_case("_blank") {
            sandbox.popups.then_some(Some("_blank"))
        } else if sandbox.sandboxed {
            // No navega marcos ni ventanas por su nombre: lo que no es suyo es una ventana nueva.
            sandbox.popups.then_some(Some("_blank"))
        } else {
            Some(Some(target))
        };
        let Some(to) = to else {
            return host.warn("navegacion de un marco bloqueada: su sandbox no la permite o el destino no se admite", target);
        };
        if request.form && !sandbox.forms {
            return host.warn("envio de formulario bloqueado: marco aislado sin allow-forms", "");
        }
        let method = if request.method.eq_ignore_ascii_case("post") { "POST" } else { "GET" };
        if method == "POST" && self.view.env.forms_blocked {
            return host.warn("envio de formulario bloqueado: documento aislado sin allow-forms", "");
        }
        let disposition = if background { Disposition::BackgroundTab } else { self.disposition(request.user_gesture, to == Some("_blank")) };
        let noreferrer = has("noreferrer");
        // Sin parte del cuerpo no se envia nada: llegaria otra cosa que la que se mando.
        if request.body.as_ref().is_some_and(|b| b.len() > MAX_FORM_BODY) {
            return host.warn("envio de formulario bloqueado: demasiado grande", "");
        }
        let req = NavigationRequest {
            opener: !has("noopener") && !noreferrer && (has("opener") || to != Some("_blank")),
            referrer_policy: if noreferrer {
                Some(ReferrerPolicy::NoReferrer)
            } else {
                referrer_policy.as_deref().and_then(ReferrerPolicy::parse).or(self.policy)
            },
            url: request.url,
            method,
            body: request.body,
            files: request.files,
            content_type: request.content_type,
            disposition,
            user_gesture: request.user_gesture,
            replace: request.replace,
            form: request.form,
        };
        match to {
            None if disposition == Disposition::CurrentTab => host.navigate_frame(Some(w::WindowRef::Child(crate::frames::key(frame))), "", req),
            None => host.navigate(req),
            Some(t) => self.go(host, Some(t), req),
        }
    }

    /// `scrollIntoView` en el documento en blanco al final de `chain`: se muestra en el, y en cada
    /// uno de los de fuera se trae a la vista su marco.
    fn reveal_in_frame(&mut self, chain: &[w::FrameStep], node: NodeId, to: Align) {
        let Some((step, rest)) = chain.split_first() else {
            return self.reveal(node, to);
        };
        let mut shown = false;
        self.in_frame(*step, |d| {
            shown = true;
            d.reveal_in_frame(rest, node, to);
        });
        if shown {
            self.reveal(step.element, Align::Nearest);
        }
    }

    /// El `scroll` de los documentos de dentro que se movieron.
    fn frame_scrolls(&mut self, now: Instant) {
        for step in self.frame_steps(crate::view::View::frames_moved) {
            self.in_frame(step, |d| {
                if std::mem::take(&mut d.view.root_moved) {
                    let root = d.dom.doc().root();
                    d.dispatch(root, DomEvent::Simple("scroll"));
                    d.expect_scroll_end(root);
                }
                d.box_scrolls(now);
                d.frame_scrolls(now);
            });
        }
    }

    /// El documento se desplazo: su `scrollend`, si alguien lo oye (puede haberse apuntado al
    /// oir el `scroll`).
    fn expect_scroll_end(&mut self, root: NodeId) {
        if self.dom.script().is_some_and(|s| s.window.listens_to(&["scrollend"])) {
            self.view.scroll_ends.push(self.dom.doc(), root);
        }
    }

    /// `scroll` de las cajas y campos de este documento que se han desplazado, y `scrollend`
    /// de lo que ya esta quieto.
    fn box_scrolls(&mut self, now: Instant) {
        if std::mem::take(&mut self.view.scroll_gesture) {
            self.view.scroll_hold = Some(now + SCROLL_SETTLE);
        }
        let moved = self.view.moved_boxes.take();
        if !moved.is_empty() {
            // Sin quien los oiga no se construye ningun evento.
            let heard = self.dom.script().is_some_and(|s| s.window.listens_to(&["scroll", "scrollend"]));
            for n in moved {
                let doc = self.dom.doc();
                if doc.is_connected(n) && (heard || doc.attr(n, "onscroll").is_some() || doc.attr(n, "onscrollend").is_some()) {
                    self.dispatch(n, DomEvent::BoxScroll("scroll"));
                    self.view.scroll_ends.push(self.dom.doc(), n);
                }
            }
        }
        if self.view.scroll_hold.is_some_and(|t| now < t) || self.dragging_bar() {
            return;
        }
        for n in self.view.scroll_ends.take() {
            let doc = self.dom.doc();
            if self.view.gliding_box(doc, n, now) {
                self.view.scroll_ends.push(doc, n);
            } else if n == doc.root() {
                self.dispatch(n, DomEvent::Simple("scrollend"));
            } else if doc.is_connected(n) {
                self.dispatch(n, DomEvent::BoxScroll("scrollend"));
            }
        }
    }

    /// Las navegaciones que pidieron los scripts, en orden.
    fn send_navigations(&mut self, host: &mut dyn Host, navigations: Vec<w::NavigationRequest>) {
        for n in navigations {
            let method = if n.method.eq_ignore_ascii_case("post") { "POST" } else { "GET" };
            let target = trim(&n.target).to_ascii_lowercase();
            let disposition = self.disposition(n.user_gesture, target == "_blank");
            // Sin parte del cuerpo no se envia nada: llegaria otra cosa que la que se mando.
            if n.body.as_ref().is_some_and(|b| b.len() > MAX_FORM_BODY) {
                host.warn("envio de formulario bloqueado: demasiado grande", "");
                continue;
            }
            let body = n.body;
            if method == "POST" && self.view.env.forms_blocked {
                host.warn("envio de formulario bloqueado: documento aislado sin allow-forms", "");
                continue;
            }
            let req = NavigationRequest {
                opener: self.keeps_opener(n.source, &target),
                referrer_policy: self.navigation_policy(n.source),
                url: n.url,
                method,
                body,
                files: n.files,
                content_type: n.content_type,
                disposition,
                user_gesture: n.user_gesture,
                replace: n.replace,
                form: n.form,
            };
            self.go(host, Some(&target), req);
        }
    }

    /// Lanza una peticion pedida por un script.
    fn script_fetch(&mut self, host: &mut dyn Host, sid: u64, r: w::FetchRequest, worker: u32) {
        // Las URL `blob:` son de la propia pagina: se sirven aqui.
        if r.url.starts_with("blob:") {
            let blob = self.dom.script().and_then(|s| s.window.resolve_blob_url(&r.url));
            self.js(move |w| match blob {
                Some((mime, bytes)) => {
                    let head = w::ResponseHead {
                        url: r.url.clone(),
                        status: 200,
                        status_text: "OK".into(),
                        headers: vec![("content-type".into(), mime)],
                        response_type: "basic".into(),
                        redirected: false,
                    };
                    w.fetch_response(sid, &head);
                    w.fetch_data(sid, &bytes);
                    w.fetch_finished(sid, true);
                }
                None => w.fetch_finished(sid, false),
            });
            return self.resume(host);
        }
        let ok = Url::parse(&r.url).is_ok_and(|u| crate::view::allowed(&u)) && r.body.as_ref().is_none_or(|b| b.len() <= MAX_FORM_BODY);
        if !ok {
            self.js(move |w| w.fetch_finished(sid, false));
            return self.resume(host);
        }
        let blocks = r.destination == w::Destination::Script;
        let integrity = Some(r.integrity.clone()).filter(|i| !trim(i).is_empty());
        // Con `integrity` el script no ve nada hasta que llega entero: nadie avisaria de lo leido.
        let paced = r.paced && integrity.is_none();
        let req = crate::host::FetchRequest { worker, paced, ..script::fetch_request(&r) };
        if !r.csp_src.is_empty() {
            self.script_csp.insert(sid, r.csp_src.clone());
        }
        if r.keepalive {
            self.keepalive.insert(sid);
        }
        self.start(host, req, Fetch::Script(sid, blocks, integrity));
    }

    /// Elementos insertados por un script, con sus descendientes: hojas, imagenes, controles.
    fn resources(&mut self, host: &mut dyn Host, nodes: &[NodeId]) {
        let mut seen = HashSet::new();
        let mut all = Vec::new();
        {
            let doc = self.dom.doc();
            for &n in nodes {
                // Ya visto: entro con todo lo que cuelga de el.
                if seen.contains(&n) || !doc.is_connected(n) {
                    continue;
                }
                for d in std::iter::once(n).chain(doc.descendants(n)) {
                    if all.len() >= MAX_INSERTED {
                        break;
                    }
                    if doc.element(d).is_some() && seen.insert(d) {
                        all.push(d);
                    }
                }
            }
        }
        for n in all {
            self.element_added(host, n, true);
            self.element_closed(host, n, true);
        }
    }

    /// Elementos cuyo texto o cuyos hijos cambio un script.
    fn texts(&mut self, host: &mut dyn Host, nodes: &[NodeId]) {
        let mut seen = HashSet::new();
        for &n in nodes {
            if !seen.insert(n) {
                continue;
            }
            let (tag, control) = {
                let doc = self.dom.doc();
                if !doc.is_connected(n) {
                    continue;
                }
                let tag = doc.element(n).filter(|e| e.namespace == rsm_dom::Namespace::Html || e.is_style()).map(|e| e.name.as_str().to_string());
                let is = |x: NodeId, names: &[&str]| doc.element(x).is_some_and(|e| names.iter().any(|t| e.is_html(t)));
                (tag, std::iter::once(n).chain(doc.ancestors(n)).take(3).find(|a| is(*a, &["select", "textarea"])))
            };
            if let Some("style" | "title") = tag.as_deref() {
                self.element_closed(host, n, true);
            }
            if let Some(c) = control {
                let doc = self.dom.doc();
                self.view.shared.forms.borrow_mut().refresh(doc, c);
                self.view.content_resized(doc, c);
            }
        }
    }
}

impl Queue {
    /// No queda nada que atender.
    pub(crate) fn is_idle(&self) -> bool {
        self.console.is_empty()
            && !self.blank
            && self.fullscreen.is_empty()
            && self.clipboard.is_empty()
            && self.frame_exits.is_empty()
            && self.frames_removed.is_empty()
            && self.pointer_lock.is_empty()
            && self.console_dropped == 0
            && self.canvases.is_empty()
            && self.canvas_layers.is_empty()
            && self.fetches.is_empty()
            && self.aborts.is_empty()
            && self.reads.is_empty()
            && self.ws.is_empty()
            && self.navigations.is_empty()
            && self.blank_navigations.is_empty()
            && self.blank_reveals.is_empty()
            && !self.reload
            && self.history.is_empty()
            && self.history_commands.is_empty()
            && self.stops.is_empty()
            && self.go.is_empty()
            && self.messages.is_empty()
            && self.idb.is_empty()
            && self.cache.is_empty()
            && self.coord.is_empty()
            && self.credentials.is_empty()
            && self.capture.is_empty()
            && self.devices.is_empty()
            && self.window_navs.is_empty()
            && self.title.is_none()
            && !self.frame
            && self.resources.is_empty()
            && self.sources_set.is_empty()
            && self.sandboxes_set.is_empty()
            && self.images.is_empty()
            && !self.removed
            && self.texts.is_empty()
            && self.style_attrs.is_empty()
            && self.csp.is_empty()
            && self.focus.is_none()
            && self.reveal.is_empty()
            && !self.scrolled
    }
}

/// Peticiones con `keepalive` que salen al irse un documento, y sus cuerpos en total: los
/// topes del estandar, que tambien aplica el navegador.
const KEEPALIVE_REQUESTS: usize = 16;
const KEEPALIVE_BYTES: usize = 64 << 10;
