//! Lo que llego de enviar un formulario (POST) no se vuelve a pedir: otra peticion seria un GET,
//! que puede traer otra pagina, y reenviar repetiria lo hecho. La respuesta se guarda en memoria y
//! volver a la entrada o duplicarla la repite por el mismo camino que una de red; si no se guardo,
//! y al recargar, se pregunta antes de reenviar lo mismo que se mando. Nada se envia sin que el
//! usuario diga «Reenviar».
//!
//! Nada de esto va a disco. Cerrar la pestana, borrar datos o cerrar el incognito la sueltan.

use crate::app::App;
use crate::app::nav::ErrorKind;
use crate::app::tab::{Entry, NavInFlight, Security, Tab, Transition, View};
use crate::app::window::Focus;
use crate::commands::PageAction;
use crate::dialogs::PageDialog;
use crate::history::EntryState;
use crate::host::PageEvent;
use crate::strings;
use rsm_net::{Fetch, Method, Request, ResponseHead};
use rsm_protocol::{DialogKind, DocumentId, PageId};
use rsm_url::Url;
use std::sync::Arc;
use std::sync::atomic::{AtomicU64, Ordering};

/// Lo mas que ocupa una respuesta guardada (cabeceras y cuerpo), y entre todas las de las ventanas
/// normales o las de incognito.
const MAX_RESPONSE: usize = 2 << 20;
const MAX_KEPT: usize = 16 << 20;
/// Lo mismo para lo que se envio (cabeceras y cuerpo).
const MAX_SENT: usize = 2 << 20;
const MAX_SENT_KEPT: usize = 8 << 20;

/// El orden en que llegaron: cuando no caben, salen las mas viejas.
static NEXT: AtomicU64 = AtomicU64::new(0);

/// La respuesta a un formulario, tal como llego.
#[derive(Debug)]
pub struct Saved {
    head: ResponseHead,
    body: Vec<u8>,
    order: u64,
}

impl Saved {
    fn size(&self) -> usize {
        size(&self.head, &self.body)
    }

    /// La respuesta otra vez, para `url`: la de la entrada, que puede llevar un fragmento.
    pub(crate) fn fetch(&self, url: &Url) -> Fetch {
        let mut head = self.head.clone();
        head.url = url.clone();
        Fetch::stored(head, &self.body)
    }
}

fn size(head: &ResponseHead, body: &[u8]) -> usize {
    head.headers.iter().map(|(n, v)| n.len() + v.len()).sum::<usize>() + body.len()
}

/// Lo que se envio: la peticion entera (con quien la pidio, el referrer, las comprobaciones de
/// `form-action`...) y el `sandbox` del documento que la pidio.
#[derive(Debug)]
pub struct Sent {
    request: Arc<Request>,
    sandbox: u32,
    order: u64,
}

impl Sent {
    fn size(&self) -> usize {
        sent_size(&self.request)
    }
}

fn sent_size(r: &Request) -> usize {
    r.url.as_str().len() + r.headers.iter().map(|(n, v)| n.len() + v.len()).sum::<usize>() + r.body.len()
}

/// La peticion que envia un formulario, si cabe lo que se guarda de ella para reenviarla.
pub(crate) fn resendable(r: &Request) -> Option<Arc<Request>> {
    (r.method == Method::Post && sent_size(r) <= MAX_SENT).then(|| Arc::new(r.clone()))
}

fn new_sent(request: Arc<Request>, sandbox: u32) -> Arc<Sent> {
    Arc::new(Sent { request, sandbox, order: NEXT.fetch_add(1, Ordering::Relaxed) })
}

/// Lo que una navegacion en curso hace con la respuesta a un envio.
pub(crate) enum Keep {
    /// La va anotando.
    Record(Box<ResponseHead>, Vec<u8>),
    /// Es una guardada que se repite, con lo que se envio para recibirla.
    Replay(Arc<Saved>, Option<Arc<Sent>>),
}

/// Con la cabecera: pone en la entrada lo que se envio y la guardada que se esta repitiendo, o
/// empieza a anotar la respuesta de un envio si se puede guardar. No se guarda la que pide no guardarse (`no-store`) ni la que
/// manda borrar datos (`Clear-Site-Data`). Lo que la red ya aplico al recibirla (cookies y HSTS) no
/// se guarda.
pub(crate) fn answered(nav: Option<&mut NavInFlight>, head: &ResponseHead, state: &mut EntryState) {
    let Some(nav) = nav else { return };
    if let Some(Keep::Replay(saved, sent)) = &nav.keep {
        (state.saved, state.sent) = (Some(saved.clone()), sent.clone());
        return;
    }
    // Tras un 303 (o 301 y 302) lo que hay es un GET: no hay nada que reenviar.
    state.sent = nav.sent.clone().filter(|_| head.posted).map(|r| new_sent(r, nav.sandbox));
    let no_store = head.headers.get_list("cache-control").iter().any(|d| d.trim().eq_ignore_ascii_case("no-store"));
    nav.keep = (head.posted && !no_store && head.headers.get("clear-site-data").is_none()).then(|| {
        let mut head = head.clone();
        head.headers.remove("set-cookie");
        head.headers.remove("strict-transport-security");
        head.from_cache = true;
        Keep::Record(Box::new(head), Vec::new())
    });
}

/// Un trozo del cuerpo: se anota si toca. Devuelve el documento al que va.
pub(crate) fn received(nav: &mut NavInFlight, data: &[u8]) -> Option<(PageId, DocumentId)> {
    if let Some(Keep::Record(head, body)) = &mut nav.keep {
        body.extend_from_slice(data);
        if size(head, body) > MAX_RESPONSE {
            nav.keep = None;
        }
    }
    nav.doc
}

/// De las guardadas (orden y bytes), las que salen para que las demas quepan en `cap`.
fn overflow(mut kept: Vec<(u64, usize)>, cap: usize) -> Vec<u64> {
    kept.sort_unstable();
    kept.dedup();
    let mut total: usize = kept.iter().map(|k| k.1).sum();
    let mut out = Vec::new();
    for (order, bytes) in kept {
        if total <= cap {
            break;
        }
        total -= bytes;
        out.push(order);
    }
    out
}

/// Lo que dice la pagina de reenvio: que no se envia sin preguntar o, sin nada que reenviar, que
/// hay que volver al formulario.
pub(crate) fn explain(tab: &Tab) -> &'static str {
    match tab.entry() {
        Some(e) if e.state.sent.is_some() => strings::RESUBMIT_ASK_TEXT,
        _ => strings::RESUBMIT_TEXT,
    }
}

/// El unico boton de la pagina de reenvio: reenviar si queda lo que se envio; si no, volver (al
/// formulario) o, sin nada detras, abrir la direccion como si se escribiera.
pub(crate) fn button(tab: &Tab) -> (&'static str, PageAction) {
    match tab.entry() {
        Some(e) if e.state.sent.is_some() => (strings::RESEND_FORM, PageAction::Reload),
        Some(e) if !tab.can_back() => (strings::OPEN_ADDRESS, PageAction::Open(e.url.as_str().into())),
        _ => (strings::GO_BACK, PageAction::Back),
    }
}

impl Tab {
    /// La entrada que, al ir a `url` de esta forma, se pediria otra vez habiendo llegado de un envio.
    pub(crate) fn sent_entry(&self, url: &Url, tr: Transition) -> Option<usize> {
        let at = match tr {
            Transition::Reload => self.index,
            Transition::BackForward(j) => Some(j),
            _ => None,
        }?;
        self.entries.get(at).filter(|e| e.post && e.url == *url).map(|_| at)
    }

    /// La recarga que pide el documento de un envio se ignora: pedirlo seria un GET.
    pub(crate) fn ignores_reload(&self, e: &PageEvent) -> bool {
        // Con el dialogo puesto, tras un «no», o sin nada que reenviar: la que pide la pagina no hace nada.
        let held = |e: &Entry| e.post && e.doc.is_some_and(|d| Some(d.0) == self.page) && (e.state.declined || e.state.sent.is_none());
        matches!(e, PageEvent::Reload { .. }) && (self.dialog.as_ref().is_some_and(|d| d.resend.is_some()) || self.entry().is_some_and(held))
    }

    /// La entrada actual, que acaba de fallar: si era un envio, volver a ella tampoco la pide.
    pub(crate) fn mark_sent(&mut self, post: bool, request: Option<Arc<Request>>, sandbox: u32) {
        if let Some(i) = self.index.filter(|_| post) {
            self.entries[i].post = true;
            self.entries[i].state.sent = request.map(|r| new_sent(r, sandbox));
        }
    }

    /// El titulo de la pagina de reenvio: la direccion, como las de error (no el del documento).
    pub(crate) fn held_title(&self) -> Option<String> {
        self.entry().filter(|_| matches!(self.view, View::Error(ErrorKind::Resubmit))).map(|e| crate::omnibox::display_url(&e.url))
    }
}

impl App {
    /// Lo que toca al ir a `url` con `req`: pedirla (`Ok(None)`), repetir la respuesta guardada o,
    /// si llego de un envio y no se puede, preguntar o ensenar que no se ha reenviado (`Err`, ya
    /// hecho).
    ///
    /// La guardada vale al volver a la entrada (y para la pestana descartada que se activa), no al
    /// recargar; y solo si hoy esa direccion se seguiria pidiendo tal cual (HSTS y HTTPS primero).
    pub(crate) fn stored_response(&mut self, w: usize, t: usize, url: &Url, tr: Transition, req: Option<&Request>) -> Result<Option<Keep>, ()> {
        // La pregunta era sobre lo que habia antes de esta navegacion.
        if self.windows[w].tabs[t].dialog.as_ref().is_some_and(|d| d.resend.is_some()) {
            self.windows[w].tabs[t].dialog = None;
        }
        if req.is_some_and(|r| r.method == Method::Post) {
            return Ok(None);
        }
        let win = &self.windows[w];
        let tab = &win.tabs[t];
        let Some(j) = tab.sent_entry(url, tr) else { return Ok(None) };
        let back = matches!(tr, Transition::BackForward(_)) || matches!(tab.view, View::Unloaded);
        let saved = tab.entries[j].state.saved.clone();
        match saved.filter(|_| back && self.s.ctx(win.incognito).client.loads_as_is(url)) {
            Some(saved) => Ok(Some(Keep::Replay(saved, tab.entries[j].state.sent.clone()))),
            None => {
                // Recargar (no activar una pestana descartada) con lo enviado a mano: se pregunta.
                let asks = tr == Transition::Reload && !matches!(tab.view, View::Unloaded);
                match tab.entries[j].state.sent.clone().filter(|_| asks) {
                    Some(sent) => self.ask_resend(w, t, sent),
                    None => self.show_resubmission(w, t, j),
                }
                Err(())
            }
        }
    }

    /// El dialogo del navegador: dice a que sitio se vuelve a enviar.
    fn ask_resend(&mut self, w: usize, t: usize, sent: Arc<Sent>) {
        let text = strings::resend_text(&sent.request.url.origin().serialize());
        let tab = &self.windows[w].tabs[t];
        // El de salida no se pisa.
        if tab.dialog.as_ref().is_some_and(|d| d.kind == DialogKind::BeforeUnload) {
            return;
        }
        let page = tab.page.unwrap_or(0);
        let doc = self.s.procs.page_doc(page);
        let mut dialog = PageDialog::new(page, 0, DialogKind::Confirm, &text, strings::RESEND_TITLE.to_string(), "").without_script(doc);
        dialog.resend = Some(sent);
        self.drop_dialog(w, t);
        let win = &mut self.windows[w];
        win.tabs[t].dialog = Some(dialog);
        if t == win.active {
            win.focus = Focus::Dialog;
        }
        win.redraw();
    }

    /// Lo contestado al dialogo: con «Reenviar», la misma peticion; con «Cancelar», nada.
    pub(crate) fn resend_answered(&mut self, w: usize, sent: &Arc<Sent>, accepted: bool) {
        let t = self.windows[w].active;
        let tab = &mut self.windows[w].tabs[t];
        let Some(i) = tab.index.filter(|&i| tab.entries.get(i).and_then(|e| e.state.sent.as_ref()).is_some_and(|s| Arc::ptr_eq(s, sent))) else {
            return;
        };
        if !accepted {
            tab.entries[i].state.declined = true;
            return;
        }
        self.s.next_nav_gesture = Some(true);
        let request = (*sent.request).clone();
        self.navigate(w, t, request.url.clone(), Transition::Reload, Some(request));
        if let Some(n) = self.windows[w].tabs[t].nav.as_mut() {
            n.sandbox = sent.sandbox;
        }
    }

    /// Carga la copia de una pestana recien duplicada: la que llego de un envio, como al volver a
    /// ella (con la respuesta guardada); las demas se recargan.
    pub(crate) fn load_copy(&mut self, w: usize, t: usize) {
        let tab = &self.windows[w].tabs[t];
        let sent = tab.entry().filter(|e| e.post).map(|e| (e.url.clone(), e.state.saved.is_some()));
        match sent.zip(tab.index) {
            Some(((url, true), j)) => self.navigate(w, t, url, Transition::BackForward(j), None),
            // Duplicar no pregunta.
            Some((_, j)) => self.show_resubmission(w, t, j),
            None => self.reload(w, t, false),
        }
    }

    /// La respuesta de un envio ha llegado entera: se guarda en las entradas de su documento.
    pub(crate) fn keep_response(&mut self, w: usize, t: usize, doc: (PageId, DocumentId), keep: Option<Keep>) {
        if let Some(Keep::Record(head, body)) = keep {
            let saved = Arc::new(Saved { head: *head, body, order: NEXT.fetch_add(1, Ordering::Relaxed) });
            for e in self.windows[w].tabs[t].entries.iter_mut().filter(|e| e.post && e.doc == Some(doc)) {
                e.state.saved = Some(saved.clone());
            }
        }
        self.trim_kept(self.windows[w].incognito);
    }

    /// Lo que no cabe entre todas las pestanas normales (o las de incognito) sale, lo mas viejo
    /// primero.
    pub(crate) fn trim_kept(&mut self, incognito: bool) {
        let entries = || self.windows.iter().filter(|x| x.incognito == incognito).flat_map(|x| x.tabs.iter()).flat_map(|tab| tab.entries.iter());
        let answers = overflow(entries().filter_map(|e| e.state.saved.as_ref()).map(|s| (s.order, s.size())).collect(), MAX_KEPT);
        let requests = overflow(entries().filter_map(|e| e.state.sent.as_ref()).map(|s| (s.order, s.size())).collect(), MAX_SENT_KEPT);
        if !answers.is_empty() {
            self.forget(incognito, |e| e.state.saved.as_ref().is_some_and(|s| answers.contains(&s.order)), |e| e.state.saved = None);
        }
        if !requests.is_empty() {
            self.forget(incognito, |e| e.state.sent.as_ref().is_some_and(|s| requests.contains(&s.order)), |e| e.state.sent = None);
        }
    }

    /// Al borrar datos, lo guardado de los envios se va con ellos.
    pub(crate) fn drop_saved(&mut self, incognito: bool) {
        self.forget(incognito, |e| e.state.saved.is_some() || e.state.sent.is_some(), |e| (e.state.saved, e.state.sent) = (None, None));
    }

    /// «Borrar los datos de este sitio»: se suelta lo que llego de el y lo que se le envio (tambien
    /// lo que acabo en otro sitio por una redireccion), en la pestana que este.
    pub(crate) fn drop_saved_of(&mut self, incognito: bool, site: &rsm_net::ClearFilter) {
        let of = |url: &Url| url.host_str().is_some_and(|h| site.site_matches(h));
        let held = |e: &Entry| {
            let sent = e.state.sent.as_ref();
            (e.state.saved.is_some() || sent.is_some()) && (of(&e.url) || sent.is_some_and(|s| of(&s.request.url)))
        };
        self.forget(incognito, held, |e| (e.state.saved, e.state.sent) = (None, None));
    }

    fn forget(&mut self, incognito: bool, which: impl Fn(&Entry) -> bool, what: impl Fn(&mut Entry)) {
        for tab in self.windows.iter_mut().filter(|x| x.incognito == incognito).flat_map(|x| x.tabs.iter_mut()) {
            // Sin tocar las pestanas que no cambian: pedirlas para cambiar rehace lo guardado en disco.
            if tab.entries.iter().any(&which) {
                tab.entries.iter_mut().filter(|e| which(e)).for_each(&what);
            }
        }
    }

    /// La entrada `j` llego de un envio: en vez de pedirla, la pagina que lo dice. La entrada se
    /// queda como estaba.
    pub(crate) fn show_resubmission(&mut self, w: usize, t: usize, j: usize) {
        self.cancel_nav(w, t);
        let tab = &mut self.windows[w].tabs[t];
        if let Some(p) = tab.page.take() {
            self.s.procs.close_page(p);
        }
        tab.index = Some(j);
        tab.entries[j].doc = None;
        tab.view = View::Error(ErrorKind::Resubmit);
        tab.hover_url = None;
        tab.drop_permissions();
        tab.security = Security::None;
        tab.loading = false;
        tab.scroll = 0.0;
        tab.hung = false;
        self.windows[w].page_ui.advanced = false;
        self.windows[w].redraw();
    }

    /// Carga en `t` la pestana cerrada que se reabre. Si llego de un envio, tampoco se pide.
    pub(crate) fn reopen(&mut self, w: usize, t: usize, url: Url, post: bool) {
        if !post {
            return self.navigate(w, t, url, Transition::Typed, None);
        }
        let entry = Entry { url, title: String::new(), favicon: None, post: true, doc: None, state: Default::default() };
        let tab = &mut self.windows[w].tabs[t];
        tab.commit_entry(entry, Transition::Typed, false);
        if let Some(j) = tab.index {
            self.show_resubmission(w, t, j);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::overflow;

    #[test]
    fn the_oldest_answers_leave_when_they_no_longer_fit() {
        // Una compartida por dos entradas (duplicada) cuenta una vez.
        let kept: Vec<(u64, usize)> = (0..8).map(|n| (n, 2)).chain([(7, 2)]).collect();
        assert_eq!(overflow(kept.clone(), 16), Vec::<u64>::new());
        assert_eq!(overflow(kept.clone(), 15), [0]);
        assert_eq!(overflow(kept, 1), [0, 1, 2, 3, 4, 5, 6, 7]);
    }
}
