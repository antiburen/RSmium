//! Como le llegan a un renderer los mensajes del navegador, por su canal y sin bloquear nunca la
//! interfaz:
//!
//! - los **datos en bloque** de la red ([`broker::send`]) solo se encolan mientras lo pendiente no
//!   llegue a [`BULK_CEILING`], y esperan en su hilo;
//! - los **controles**, pequenos y que nadie repite, entran tambien con la cola llena
//!   ([`AsyncChannel::send_control`]);
//! - lo demas (documentos, respuestas, `postMessage`) va **en orden** por [`Ordered`]: si no cabe,
//!   espera en una cola del navegador en lugar de perderse;
//! - el renderer que **no recoge**, y el que hace esperar demasiado, se expulsan;
//! - los `postMessage` y los de puertos llevan ademas **control de flujo**: quien los manda solo
//!   tiene una ventana de ellos en el navegador ([`Credit`]) y el resto espera en su memoria.
//!
//! Un control puede adelantar a lo que espera en orden, nunca al reves: lo que no deba adelantar a
//! un documento o a sus datos no es un control.
//!
//! [`broker::send`]: crate::host::broker::send

use crate::coord::Client;
use crate::host::{PageEvent, Processes, storage_out};
use rsm_protocol::{DocumentId, PageId, ToRenderer, limits};
use rsm_sys::ipc::{AsyncChannel, IpcError};
use std::collections::{HashMap, VecDeque};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, MutexGuard};

/// Techo de la cola del canal para los datos en bloque. Queda por debajo de la parte de IndexedDB
/// y Cache Storage ([`storage_out::CHANNEL_SHARE`]): con el mismo techo, una descarga que sature el
/// canal no les dejaria sitio nunca.
pub(crate) const BULK_CEILING: usize = storage_out::CHANNEL_SHARE / 2;

/// Tope de lo que espera en orden: lo que va a un renderer, y por separado lo que un renderer
/// manda a otros.
const QUEUE_LIMIT: usize = 256 << 20;
/// Tope entre todos.
const QUEUED_TOTAL_LIMIT: usize = 1 << 30;
/// Lo que ocupa en el navegador un mensaje que espera, ademas de sus bytes.
const ENTRY_COST: usize = 128;

/// Pruebas: hacer como un renderer que no recoge lo que va en orden, o que no admite arboles de
/// marcos.
#[cfg(feature = "pruebas")]
#[derive(Clone, Copy, PartialEq, Eq, Default, Debug)]
pub enum TestDelivery {
    #[default]
    Normal,
    Stalled,
    NoFrameTrees,
}

const NOT_READING: &str = "el renderer no recoge sus mensajes";
const FLOODING: &str = "el renderer hace esperar demasiados mensajes";

/// Mensajes pequenos cuyo efecto alguien espera o que nadie volvera a mandar. Sin comodin: un
/// mensaje nuevo no compila hasta que se decide por donde va.
fn is_control(m: &ToRenderer) -> bool {
    use ToRenderer as R;
    match m {
        R::Ping { .. }
        | R::Shutdown {}
        | R::FontData { .. }
        | R::MediaFormats { .. }
        | R::MediaEvent { .. }
        | R::CreatePage { .. }
        | R::ClosePage { .. }
        | R::Surface { .. }
        | R::SurfaceAck { .. }
        | R::Input { .. }
        | R::Resize { .. }
        | R::Visibility { .. }
        | R::Zoom { .. }
        | R::Screen { .. }
        | R::GlLayers { .. }
        | R::FrameRendered { .. }
        | R::Fullscreen { .. }
        | R::FrameFullscreen { .. }
        | R::PointerLock { .. }
        | R::PictureInPicture { .. }
        | R::MediaMenu { .. }
        | R::MediaButton { .. }
        | R::SetColorScheme { .. }
        // Quien lo espera tiene mensajes parados.
        | R::MessageCredit { .. }
        // Quien sube algo grande no manda mas hasta tenerlo.
        | R::UploadCredit { .. }
        | R::BeforeUnload { .. }
        // Hay script parado esperandola.
        | R::DialogReply { .. } => true,
        // El de una peticion rechazada: no hay datos suyos que no deba adelantar.
        R::NetEnd { error, body, .. } => error.is_some() && body.is_none(),
        // Documentos, datos y respuestas: en su orden y sin reserva.
        R::Init { .. }
        | R::Environment { .. }
        | R::ScriptContext { .. }
        | R::FrameContext { .. }
        | R::FrameTree { .. }
        | R::LoadDocument { .. }
        | R::DocumentData { .. }
        | R::DocumentTiming { .. }
        | R::DocumentEnd { .. }
        | R::RestoreSameDocument { .. }
        | R::HistoryList { .. }
        | R::TraversalLeaving { .. }
        // No pueden adelantar al documento que congelan o descongelan.
        | R::Freeze { .. }
        | R::Thaw { .. }
        | R::Stop { .. }
        | R::Find { .. }
        | R::StopFind { .. }
        | R::Edit { .. }
        // Los pixeles van delante de la orden o la respuesta que los describe.
        | R::ClipboardPixels { .. }
        | R::ClipboardReply { .. }
        // `Context` llega antes que su documento.
        | R::WindowState { .. }
        | R::Credentials { .. }
        | R::AutofillFill { .. }
        | R::TestEval { .. }
        | R::FrameLoaded { .. }
        | R::FrameKept { .. }
        | R::FrameMessage { .. }
        | R::PortMessage { .. }
        // En orden con el mensaje del que es trozo.
        | R::MessagePart { .. }
        | R::Broadcast { .. }
        | R::Locks { .. }
        | R::PermissionReply { .. }
        // Detras de su `ScriptContext`, que dice lo mismo.
        | R::PermissionStates { .. }
        | R::Capture { .. }
        | R::CookieReply { .. }
        | R::StorageReply { .. }
        | R::Idb { .. }
        | R::Cache { .. }
        // El arranque del hilo va detras de su documento, y sus mensajes en orden.
        | R::ServiceWorker { .. }
        | R::StartServiceWorker { .. }
        // Lo mismo: el arranque, sus conexiones y los `error`, en orden con sus mensajes.
        | R::StartSharedWorker { .. }
        | R::SharedWorkerConnect { .. }
        // Delante del mensaje que los trae.
        | R::PortsArrive { .. }
        | R::SharedWorkerError { .. }
        | R::NetResponse { .. }
        | R::NetData { .. }
        | R::NetBlocked { .. }
        | R::WsOpened { .. }
        | R::WsMessage { .. }
        | R::WsPart { .. }
        | R::WsSent { .. }
        // Antes que la respuesta de su peticion.
        | R::UploadSent { .. }
        | R::WsFailed { .. }
        | R::WsClosed { .. }
        // El siguiente fotograma lo vuelve a pedir; las de WebGL se reenvian solas.
        | R::FrameTick { .. }
        | R::Gl { .. } => false,
    }
}

/// La pagina a la que va `m`. Sin comodin, como [`is_control`].
fn page_of(m: &ToRenderer) -> Option<PageId> {
    use ToRenderer as R;
    match m {
        R::Init { .. }
        | R::Shutdown {}
        | R::Ping { .. }
        | R::FontData { .. }
        | R::MediaFormats { .. }
        | R::Environment { .. }
        | R::SetColorScheme { .. }
        | R::MessageCredit { .. }
        | R::Gl { .. } => None,
        R::CreatePage { page, .. }
        | R::ClosePage { page }
        | R::Surface { page, .. }
        | R::SurfaceAck { page, .. }
        | R::Input { page, .. }
        | R::Resize { page, .. }
        | R::Visibility { page, .. }
        | R::Zoom { page, .. }
        | R::Screen { page, .. }
        | R::GlLayers { page, .. }
        | R::FrameRendered { page, .. }
        | R::Fullscreen { page, .. }
        | R::FrameFullscreen { page, .. }
        | R::PointerLock { page, .. }
        | R::PictureInPicture { page, .. }
        | R::MediaMenu { page, .. }
        | R::MediaButton { page, .. }
        | R::Freeze { page }
        | R::Thaw { page, .. }
        | R::BeforeUnload { page, .. }
        | R::DialogReply { page, .. }
        | R::ScriptContext { page, .. }
        | R::FrameContext { page, .. }
        | R::FrameTree { page, .. }
        | R::LoadDocument { page, .. }
        | R::DocumentData { page, .. }
        | R::DocumentTiming { page, .. }
        | R::DocumentEnd { page, .. }
        | R::RestoreSameDocument { page, .. }
        | R::HistoryList { page, .. }
        | R::TraversalLeaving { page, .. }
        | R::Stop { page }
        | R::Find { page, .. }
        | R::StopFind { page, .. }
        | R::Edit { page, .. }
        | R::ClipboardPixels { page, .. }
        | R::ClipboardReply { page, .. }
        | R::WindowState { page, .. }
        | R::Credentials { page, .. }
        | R::AutofillFill { page, .. }
        | R::TestEval { page, .. }
        | R::FrameLoaded { page, .. }
        | R::FrameKept { page, .. }
        | R::FrameMessage { page, .. }
        | R::PortMessage { page, .. }
        | R::MessagePart { page, .. }
        | R::Broadcast { page, .. }
        | R::Locks { page, .. }
        | R::PermissionReply { page, .. }
        | R::PermissionStates { page, .. }
        | R::Capture { page, .. }
        | R::CookieReply { page, .. }
        | R::StorageReply { page, .. }
        | R::Idb { page, .. }
        | R::Cache { page, .. }
        | R::ServiceWorker { page, .. }
        | R::StartServiceWorker { page, .. }
        | R::StartSharedWorker { page, .. }
        | R::SharedWorkerConnect { page, .. }
        | R::PortsArrive { page, .. }
        | R::SharedWorkerError { page, .. }
        | R::MediaEvent { page, .. }
        | R::NetResponse { page, .. }
        | R::NetData { page, .. }
        | R::NetEnd { page, .. }
        | R::NetBlocked { page, .. }
        | R::WsOpened { page, .. }
        | R::WsMessage { page, .. }
        | R::WsPart { page, .. }
        | R::WsSent { page, .. }
        | R::UploadCredit { page, .. }
        | R::UploadSent { page, .. }
        | R::WsFailed { page, .. }
        | R::WsClosed { page, .. }
        | R::FrameTick { page } => Some(*page),
    }
}

/// A quien se le apunta un mensaje que espera.
#[derive(Clone, Copy, PartialEq, Eq, Hash, Debug)]
pub(crate) enum Payer {
    /// Al renderer al que va.
    Receiver(u32),
    /// Al renderer que lo manda a otro (`postMessage`, puertos, `BroadcastChannel`), aunque ya no
    /// exista cuando se entregue.
    Sender(u32),
}

impl Payer {
    fn host(self) -> u32 {
        match self {
            Payer::Receiver(h) | Payer::Sender(h) => h,
        }
    }
}

struct Ledger {
    owed: HashMap<Payer, usize>,
    total: usize,
    limit: usize,
    total_limit: usize,
    /// Los que pasaron un tope, por expulsar.
    culprits: Vec<u32>,
    /// Bytes y mensajes de ventana o puerto de cada renderer que el navegador aun tiene.
    unacked: HashMap<u32, (usize, usize)>,
    /// Los que ya salieron, por devolverle.
    credits: HashMap<u32, (usize, usize)>,
}

/// La cuenta, entre todos los renderers, de lo que espera en orden.
#[derive(Clone)]
pub(crate) struct Accounts(Arc<Mutex<Ledger>>);

impl Default for Accounts {
    fn default() -> Self {
        Accounts::with_limits(QUEUE_LIMIT, QUEUED_TOTAL_LIMIT)
    }
}

impl Accounts {
    fn with_limits(limit: usize, total_limit: usize) -> Self {
        let (owed, unacked, credits) = Default::default();
        Accounts(Arc::new(Mutex::new(Ledger { owed, total: 0, limit, total_limit, culprits: Vec::new(), unacked, credits })))
    }

    /// Llega de `host` un trozo (`messages` 0) o un mensaje de ventana o puerto. `None`: no
    /// respeta la ventana, que un renderer honrado nunca pasa.
    pub(crate) fn receive(&self, host: u32, bytes: usize, messages: usize) -> Option<Credit> {
        let mut l = self.ledger();
        let (b, n) = l.unacked.entry(host).or_default();
        *b += bytes;
        *n += messages;
        // Con la ventana casi llena aun puede salir un mensaje entero.
        let most = limits::MESSAGE_WINDOW_BYTES + limits::MAX_WINDOW_MESSAGE + limits::MESSAGE_COST;
        let ok = *b <= most && *n <= limits::MESSAGE_WINDOW_COUNT;
        drop(l);
        let credit = Credit { accounts: self.clone(), host, bytes, messages };
        ok.then_some(credit)
    }

    /// Lo que hay que devolver a cada renderer: (renderer, bytes, mensajes). Hasta aqui contaba
    /// en su ventana: quien no espera a la devolucion la pasa aunque nada de lo suyo se quede.
    fn take_credits(&self) -> Vec<(u32, usize, usize)> {
        let mut l = self.ledger();
        let back: Vec<_> = l.credits.drain().map(|(h, (b, n))| (h, b, n)).collect();
        for &(host, bytes, messages) in &back {
            if let Some((b, n)) = l.unacked.get_mut(&host) {
                *b = b.saturating_sub(bytes);
                *n = n.saturating_sub(messages);
                if (*b, *n) == (0, 0) {
                    l.unacked.remove(&host);
                }
            }
        }
        back
    }

    fn ledger(&self) -> MutexGuard<'_, Ledger> {
        self.0.lock().unwrap_or_else(|e| e.into_inner())
    }

    /// Apunta `len` bytes a `who`. `None`: no caben. Con `blame` se anota a quien expulsar; si el
    /// tope es el de todos, al que mas tenga apuntado.
    fn charge(&self, who: Payer, len: usize, blame: bool) -> Option<Charge> {
        let mut l = self.ledger();
        let owed = l.owed.get(&who).copied().unwrap_or(0);
        let culprit = if owed + len > l.limit {
            blame.then_some(who.host())
        } else if l.total + len > l.total_limit {
            let mut by_host: HashMap<u32, usize> = HashMap::from([(who.host(), len)]);
            for (p, n) in &l.owed {
                *by_host.entry(p.host()).or_default() += n;
            }
            by_host.into_iter().max_by_key(|&(h, n)| (n, h)).map(|(h, _)| h)
        } else {
            l.owed.insert(who, owed + len);
            l.total += len;
            return Some(Charge { accounts: self.clone(), who, len });
        };
        if let Some(c) = culprit.filter(|c| !l.culprits.contains(c)) {
            l.culprits.push(c);
        }
        None
    }

    fn take_culprits(&self) -> Vec<u32> {
        std::mem::take(&mut self.ledger().culprits)
    }
}

/// Lo apuntado por un mensaje; se descuenta al soltarlo.
struct Charge {
    accounts: Accounts,
    who: Payer,
    len: usize,
}

impl Drop for Charge {
    fn drop(&mut self) {
        let mut l = self.accounts.ledger();
        l.total -= self.len;
        if let Some(n) = l.owed.get_mut(&self.who) {
            *n -= self.len;
            if *n == 0 {
                l.owed.remove(&self.who);
            }
        }
    }
}

/// Sitio de la ventana de un renderer que ocupa algo suyo mientras el navegador lo tiene; al
/// soltarlo (salio hacia su destino, o se descarto) se le devuelve.
pub(crate) struct Credit {
    accounts: Accounts,
    host: u32,
    bytes: usize,
    messages: usize,
}

impl Credit {
    /// Junta a este lo que ocupa `other`, del mismo renderer.
    pub(crate) fn absorb(&mut self, mut other: Credit) {
        self.bytes += std::mem::take(&mut other.bytes);
        self.messages += std::mem::take(&mut other.messages);
    }
}

impl Drop for Credit {
    fn drop(&mut self) {
        if (self.bytes, self.messages) == (0, 0) {
            return;
        }
        let mut l = self.accounts.ledger();
        let (b, n) = l.credits.entry(self.host).or_default();
        *b += self.bytes;
        *n += self.messages;
    }
}

struct Waiting {
    bytes: Vec<u8>,
    page: Option<PageId>,
    kind: Kind,
    /// De `BroadcastChannel`: documento, contexto y bytes con que se le apunto como pendiente.
    broadcast: Option<(DocumentId, u32, u64)>,
    charge: Charge,
    credit: Option<crate::coord::Held>,
}

#[derive(Clone, Copy, PartialEq, Eq)]
enum Kind {
    /// Mientras espere una entrada, las siguientes van detras: entre ellas no se adelantan.
    Input,
    /// Uno nuevo sustituye al anterior de la pagina si este es lo ultimo que le espera: si
    /// detras hay algo suyo (el aviso de carga de un marco), no se quita ni se adelanta.
    Tree,
    /// Estado de la pagina: sigue valiendo si cambia su documento.
    Freezing,
    Other,
}

impl Kind {
    fn of(m: &ToRenderer) -> Kind {
        match m {
            ToRenderer::Input { .. } => Kind::Input,
            ToRenderer::FrameTree { .. } => Kind::Tree,
            ToRenderer::Freeze { .. } | ToRenderer::Thaw { .. } => Kind::Freezing,
            _ => Kind::Other,
        }
    }
}

/// Los mensajes de un renderer que van en orden y esperan sitio en su canal.
#[derive(Default)]
pub(crate) struct Ordered {
    q: VecDeque<Waiting>,
    #[cfg(feature = "pruebas")]
    test: TestDelivery,
}

impl Ordered {
    /// Manda `m` sin bloquear: un control, ya; lo demas, en orden tras lo que este esperando.
    /// `false`: no se va a entregar (canal roto o demasiado esperando).
    pub fn deliver(&mut self, chan: &AsyncChannel, m: &ToRenderer, payer: Payer, accounts: &Accounts) -> bool {
        if !checked(m) {
            return false;
        }
        let (kind, page, bytes) = (Kind::of(m), page_of(m), m.encode());
        if is_control(m) && !(kind == Kind::Input && self.q.iter().any(|w| w.kind == Kind::Input)) {
            match chan.send_control(bytes.clone()) {
                Ok(()) => return true,
                // Un texto de entrada muy largo no cabe como control: va en orden, sin partirlo.
                Err(IpcError::TooLarge { .. }) => {}
                Err(_) => return false,
            }
        }
        #[cfg(feature = "pruebas")]
        if kind == Kind::Tree && self.test == TestDelivery::NoFrameTrees {
            return false;
        }
        if kind == Kind::Tree
            && let Some(last) = self.q.iter().rposition(|w| w.page == page)
            && self.q[last].kind == Kind::Tree
        {
            self.q.remove(last);
        }
        if self.q.is_empty() && !self.stalled() {
            match chan.send_below(bytes.clone(), storage_out::CHANNEL_SHARE) {
                Ok(()) => return true,
                Err(IpcError::QueueFull) => {}
                Err(_) => return false,
            }
        }
        // Un documento que no cabe cancela su navegacion; no es motivo para expulsar a nadie.
        let blame = !matches!(m, ToRenderer::DocumentData { .. });
        let Some(charge) = accounts.charge(payer, bytes.len() + ENTRY_COST, blame) else { return false };
        let broadcast = match m {
            ToRenderer::Broadcast { doc, ctx, data, .. } => Some((*doc, *ctx, data.0.len() as u64)),
            _ => None,
        };
        self.q.push_back(Waiting { bytes, page, kind, broadcast, charge, credit: None });
        true
    }

    /// Pasa al canal el primero que espera, si cabe.
    pub fn pump_one(&mut self, chan: &AsyncChannel) -> bool {
        if self.stalled() {
            return false;
        }
        let Some(w) = self.q.front() else { return false };
        match chan.send_below(w.bytes.clone(), storage_out::CHANNEL_SHARE) {
            Ok(()) => {
                self.q.pop_front();
                true
            }
            Err(IpcError::QueueFull) => false,
            // Canal roto: el renderer se va a dar por perdido y no queda a quien escribir.
            Err(_) => {
                self.q.clear();
                false
            }
        }
    }

    pub fn is_empty(&self) -> bool {
        self.q.is_empty()
    }

    /// La pagina cambia de documento o se cierra: lo que esperaba para el anterior se descarta.
    pub fn forget_page(&mut self, page: PageId) {
        self.q.retain(|w| w.page != Some(page) || w.kind == Kind::Freezing);
    }

    /// Descarta lo que mando `host` a este renderer. Devuelve lo de `BroadcastChannel`, que hay que
    /// dejar de contar como pendiente de quien lo esperaba: pagina, documento, contexto y bytes.
    fn forget_sender(&mut self, host: u32) -> Vec<(PageId, DocumentId, u32, u64)> {
        let mut dropped = Vec::new();
        self.q.retain(|w| {
            let keep = w.charge.who != Payer::Sender(host);
            if !keep && let (Some(page), Some((doc, ctx, bytes))) = (w.page, w.broadcast) {
                dropped.push((page, doc, ctx, bytes));
            }
            keep
        });
        dropped
    }

    /// Si hace como que su renderer no recoge (solo en pruebas, ver `TestDelivery`).
    #[cfg(feature = "pruebas")]
    fn stalled(&self) -> bool {
        self.test == TestDelivery::Stalled
    }

    #[cfg(not(feature = "pruebas"))]
    fn stalled(&self) -> bool {
        false
    }
}

/// Mensajes que no salieron porque el renderer los habria rechazado.
static REFUSED: AtomicU64 = AtomicU64::new(0);

/// Si `m` se puede mandar. El renderer termina al leer uno que no pasa su validacion, asi que es un
/// fallo del navegador: con `strict` (compilacion de depuracion) se detiene aqui con el motivo; sin
/// el, no sale, se cuenta y se dice.
fn sendable(m: &ToRenderer, strict: bool) -> bool {
    let Err(e) = m.validate() else { return true };
    assert!(!strict, "mensaje al renderer no valido: {e}");
    let n = REFUSED.fetch_add(1, Ordering::Relaxed) + 1;
    eprintln!("rsmium: mensaje al renderer descartado por no valido ({n} desde el arranque): {e}");
    false
}

/// [`sendable`] para lo que se manda sin pasar por aqui.
pub(crate) fn checked(m: &ToRenderer) -> bool {
    sendable(m, cfg!(debug_assertions))
}

/// Encola `m` sin bloquear, por el camino que le toca. Para los hilos, que solo mandan controles.
pub(crate) fn post(chan: &AsyncChannel, m: &ToRenderer) -> Result<(), IpcError> {
    if !checked(m) {
        return Ok(());
    }
    let bytes = m.encode();
    if !is_control(m) {
        return chan.send(bytes);
    }
    match chan.send_control(bytes.clone()) {
        // Un texto de entrada muy largo no cabe como control: va como los demas, sin partirlo.
        Err(IpcError::TooLarge { .. }) => chan.send(bytes),
        r => r,
    }
}

impl Processes {
    /// Manda `m` a `host`, pagado por `payer` si tiene que esperar (ver [`Ordered::deliver`]).
    pub(crate) fn deliver(&mut self, host: u32, m: &ToRenderer, payer: Payer) -> bool {
        self.deliver_credited(host, m, payer, None)
    }

    /// Como [`Self::deliver`]; si `m` se queda esperando, retiene `credit` hasta que salga, y si
    /// no, se devuelve ya.
    pub(crate) fn deliver_credited(&mut self, host: u32, m: &ToRenderer, payer: Payer, credit: Option<crate::coord::Held>) -> bool {
        let Some(h) = self.hosts.get_mut(&host) else { return false };
        let was_empty = h.ordered.is_empty();
        let waiting = h.ordered.q.len();
        let sent = h.ordered.deliver(&h.chan, m, payer, &self.accounts);
        if h.ordered.q.len() > waiting
            && let Some(w) = h.ordered.q.back_mut()
        {
            w.credit = credit;
        }
        if was_empty && !h.ordered.is_empty() {
            self.flush_queues(host);
        }
        sent
    }

    /// El ultimo que espera para `host` es un envio de `BroadcastChannel` partido en trozos: cuenta
    /// con sus datos enteros.
    pub(crate) fn queued_broadcast_bytes(&mut self, host: u32, bytes: u64) {
        if let Some((_, _, n)) = self.hosts.get_mut(&host).and_then(|h| h.ordered.q.back_mut()).and_then(|w| w.broadcast.as_mut()) {
            *n = bytes;
        }
    }

    /// Da al canal de `host` lo que quepa de sus colas; si queda algo, pide aviso para seguir cuando
    /// se vacie.
    pub(crate) fn flush_queues(&mut self, host: u32) {
        let Some(h) = self.hosts.get_mut(&host) else { return };
        pump(&mut h.ordered, &mut h.storage, &h.chan);
        if (!h.ordered.is_empty() && !h.ordered.stalled()) || !h.storage.is_empty() {
            let inbox = self.inbox.clone();
            h.chan.when_below(storage_out::CHANNEL_SHARE / 2, move || inbox.wake());
        }
        self.idb.set_backlog(host, h.storage.idb());
        // Lo que ya tiene margen sigue en la vuelta siguiente, no aqui: la interfaz no se queda
        // ejecutando lecturas al ritmo de un renderer.
        if self.idb.resumable() {
            self.inbox.wake();
        }
    }

    /// Lo que espera para la pagina es de un documento que ya no esta.
    pub(crate) fn forget_queued(&mut self, page: PageId) {
        for h in self.hosts.values_mut() {
            h.ordered.forget_page(page);
        }
        // Lo descartado puede devolver sitio a quien lo mando: que haya una vuelta que se lo diga.
        self.inbox.wake();
    }

    /// Dice a cada renderer lo que ya salio de lo que mando a otros.
    pub(crate) fn return_credits(&mut self) {
        for (host, bytes, messages) in self.accounts.take_credits() {
            if let Some(h) = self.hosts.get(&host) {
                let _ = post(&h.chan, &ToRenderer::MessageCredit { bytes: bytes as u64, messages: messages as u32 });
            }
        }
    }

    /// Expulsa a los renderers que dejaron de recoger sus mensajes y a los que hacen esperar
    /// demasiados.
    pub(crate) fn evict_unread(&mut self, out: &mut Vec<PageEvent>) {
        let unread: Vec<u32> = self.hosts.iter().filter(|(_, h)| h.chan.stalled()).map(|(&id, _)| id).collect();
        for id in unread {
            self.violation(id, NOT_READING.into(), out);
        }
        for id in self.accounts.take_culprits() {
            // Lo suyo no se entrega, aunque ya no exista.
            self.coord.forget_sender(id);
            for (&to, h) in self.hosts.iter_mut() {
                for (page, doc, ctx, bytes) in h.ordered.forget_sender(id) {
                    self.coord.returned(Client { host: to, page, doc, ctx }, bytes);
                }
            }
            if self.hosts.contains_key(&id) {
                self.violation(id, FLOODING.into(), out);
            }
        }
    }
}

/// Ganchos de las pruebas de integracion.
#[cfg(feature = "pruebas")]
impl Processes {
    /// Topes pequenos de lo que espera en orden. Antes de que nada espere.
    pub fn set_queue_limits(&mut self, limit: usize, total_limit: usize) {
        self.accounts = Accounts::with_limits(limit, total_limit);
    }

    /// Como se le entrega en orden al renderer de `page`.
    pub fn set_delivery(&mut self, page: PageId, test: TestDelivery) {
        let Some(host) = self.pages.get(&page).map(|p| p.host) else { return };
        if let Some(h) = self.hosts.get_mut(&host) {
            h.ordered.test = test;
        }
        self.flush_queues(host);
    }

    /// Bytes que esperan en orden a que haya sitio en el canal de algun renderer.
    pub fn queued_total(&self) -> usize {
        self.accounts.ledger().total
    }

    /// Bytes de `BroadcastChannel` pendientes del renderer de `page`.
    pub fn broadcast_pending(&self, page: PageId) -> u64 {
        self.pages.get(&page).map_or(0, |p| self.coord.pending_of(p.host))
    }
}

/// Uno de cada cola mientras quepan: ninguna deja sin sitio a la otra.
fn pump(ordered: &mut Ordered, storage: &mut storage_out::StorageOut, chan: &AsyncChannel) {
    loop {
        let a = ordered.pump_one(chan);
        let b = storage.pump_one(chan);
        if !a && !b {
            return;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::host::broker;
    use rsm_protocol::{Bytes, ColorScheme, InputEvent, NetErrorCode};
    use rsm_sys::ipc::{Channel, Limits, Patience};
    use std::time::{Duration, Instant};

    /// Un canal con los topes del navegador y su otro extremo, que no lee.
    fn unread() -> (AsyncChannel, Channel) {
        let limits = Limits { max_message: 8 << 20, max_queued_bytes: 64 << 20, write_timeout: None, read_timeout: None };
        let (a, b) = Channel::pair_with(limits).unwrap();
        (a.spawn(|_| {}).unwrap(), b)
    }

    /// Un mensaje que el renderer rechazaria no sale, y se cuenta.
    #[test]
    fn a_message_the_renderer_would_refuse_is_not_sent() {
        let bad = ToRenderer::FontData { file: limits::MAX_FONT_FILES, shared: None, frozen: false };
        let before = REFUSED.load(Ordering::Relaxed);
        assert!(!sendable(&bad, false));
        assert!(REFUSED.load(Ordering::Relaxed) > before);
        assert!(sendable(&data(1 << 16), true));
    }

    fn data(len: usize) -> ToRenderer {
        ToRenderer::NetData { page: 1, request: 1, data: Bytes(vec![0; len]) }
    }

    #[test]
    fn los_controles_entran_con_la_cola_llena() {
        let (a, _b) = unread();
        for _ in 0..8 {
            a.send(vec![0; 8 << 20]).unwrap();
        }
        let controls = [
            ToRenderer::Ping { seq: 1 },
            ToRenderer::Shutdown {},
            ToRenderer::CreatePage { page: 1, width: 1, height: 1, scale: 1.0, zoom: 1.0, visible: true },
            ToRenderer::ClosePage { page: 1 },
            ToRenderer::Surface { page: 1, surface: 1, handle: 1, width: 1, height: 1 },
            ToRenderer::SurfaceAck { page: 1, surface: 1, buffer: 0 },
            ToRenderer::Input { page: 1, doc: 1, event: InputEvent::MouseLeave {} },
            ToRenderer::Resize { page: 1, width: 1, height: 1, scale: 1.0 },
            ToRenderer::Visibility { page: 1, visible: false },
            ToRenderer::SetColorScheme { scheme: ColorScheme::Dark },
            ToRenderer::BeforeUnload { page: 1, request: 1 },
            ToRenderer::DialogReply { page: 1, dialog: 1, accepted: true, text: None },
            ToRenderer::Fullscreen { page: 1, doc: 1, request: 0, on: false },
            ToRenderer::FrameFullscreen { page: 1, doc: 1, frame: 1, on: false },
            ToRenderer::NetEnd { page: 1, request: 1, error: Some(NetErrorCode::Blocked), body: None },
        ];
        for m in &controls {
            assert!(post(&a, m).is_ok(), "{m:?}");
        }
        // Los datos, lo que va en orden detras de ellos y el texto que no cabe como control, no.
        let others = [
            data(1),
            ToRenderer::Freeze { page: 1 },
            ToRenderer::Thaw { page: 1, session: None },
            ToRenderer::DocumentEnd { page: 1, doc: 1, error: None },
            ToRenderer::NetEnd { page: 1, request: 1, error: None, body: None },
            ToRenderer::Input { page: 1, doc: 1, event: InputEvent::Text { text: "a".repeat(8 << 10) } },
        ];
        for m in &others {
            assert!(matches!(post(&a, m), Err(IpcError::QueueFull)), "{m:?}");
        }
        assert!(!a.stalled());
    }

    #[test]
    fn una_descarga_deja_sitio_al_almacen() {
        let (a, _b) = unread();
        let mut sent = 0;
        // Con la espera ya agotada, `send` falla en cuanto no tiene sitio.
        let spent = || {
            let mut p = Patience::new(Instant::now());
            p.round(Duration::from_secs(3600), Instant::now());
            Some(p)
        };
        while broker::send(&a, &data(1 << 20), &mut spent()) {
            sent += 1;
            assert!(sent < 64);
        }
        assert!(a.queued_bytes() < BULK_CEILING + (2 << 20), "{}", a.queued_bytes());
        let mut out = storage_out::StorageOut::default();
        out.push_idb(rsm_idb::Client { host: 1, page: 1, doc: 1, ctx: 0 }, vec![7; 10]);
        out.pump(&a);
        assert!(out.is_empty(), "el almacen no tiene sitio");
    }

    const FULL: usize = 8 << 20;

    /// Deja el canal sin sitio para nada que no sea un control.
    fn fill(a: &AsyncChannel) {
        while a.send(vec![0; FULL]).is_ok() {}
    }

    fn part(page: PageId, len: usize) -> ToRenderer {
        ToRenderer::DocumentData { page, doc: 1, data: Bytes(vec![0; len]) }
    }

    fn tree(page: PageId, self_index: u32) -> ToRenderer {
        let (top, parent, children) = Default::default();
        let (same_top, same_parent, same_siblings, same_children, same_grandchildren) = Default::default();
        ToRenderer::FrameTree { page, doc: 1, self_index, top, parent, children, same_top, same_parent, same_siblings, same_children, same_grandchildren }
    }

    fn end(page: PageId) -> ToRenderer {
        ToRenderer::DocumentEnd { page, doc: 1, error: None }
    }

    fn deliver(o: &mut Ordered, a: &AsyncChannel, m: &ToRenderer) -> bool {
        o.deliver(a, m, Payer::Receiver(1), &Accounts::default())
    }

    /// Lee lo que llega, saltando el relleno, hasta `n` mensajes, mientras `pump` sigue dando.
    fn read(b: Channel, n: usize, mut pump: impl FnMut()) -> Vec<ToRenderer> {
        let reader = std::thread::spawn(move || {
            let mut got = Vec::new();
            while got.len() < n {
                let m = b.recv().unwrap();
                if m.len() != FULL || ToRenderer::decode(&m).is_ok() {
                    got.push(ToRenderer::decode(&m).unwrap());
                }
            }
            got
        });
        while !reader.is_finished() {
            pump();
            std::thread::yield_now();
        }
        reader.join().unwrap()
    }

    #[test]
    fn lo_que_no_cabe_espera_y_llega_en_orden() {
        let (a, b) = unread();
        fill(&a);
        let mut o = Ordered::default();
        let message = ToRenderer::FrameMessage {
            page: 1,
            doc: 1,
            source: rsm_protocol::WindowRef::Top {},
            origin: "https://a.example".into(),
            data: Bytes(vec![5; 10]),
            ports: Vec::new(),
        };
        let sent = [part(1, 1 << 20), message, ToRenderer::Freeze { page: 1 }, end(1)];
        for m in &sent {
            assert!(deliver(&mut o, &a, m), "{m:?}");
        }
        // Un control entra ya y los adelanta.
        assert!(deliver(&mut o, &a, &ToRenderer::Ping { seq: 9 }));
        let got = read(b, 5, || while o.pump_one(&a) {});
        assert_eq!(got[0], ToRenderer::Ping { seq: 9 });
        assert_eq!(got[1..], sent);
        assert!(o.is_empty());
    }

    #[test]
    fn una_entrada_no_adelanta_a_otra_que_espera() {
        let (a, b) = unread();
        fill(&a);
        let mut o = Ordered::default();
        let input = |event| ToRenderer::Input { page: 1, doc: 1, event };
        let long = input(InputEvent::Text { text: "a".repeat(rsm_protocol::limits::MAX_INPUT_TEXT) });
        let enter = input(InputEvent::ImeEnd {});
        assert!(deliver(&mut o, &a, &long));
        assert!(deliver(&mut o, &a, &enter));
        assert_eq!(read(b, 2, || while o.pump_one(&a) {}), [long, enter]);
    }

    #[test]
    fn al_cambiar_de_documento_se_descarta_lo_que_esperaba() {
        let (a, b) = unread();
        fill(&a);
        let mut o = Ordered::default();
        for m in [part(1, 10), ToRenderer::Freeze { page: 1 }, part(2, 10), tree(2, 1), end(1), tree(2, 2)] {
            assert!(deliver(&mut o, &a, &m));
        }
        o.forget_page(1);
        // De la pagina 2 solo vale el ultimo arbol; de la 1 queda su estado.
        assert_eq!(read(b, 3, || while o.pump_one(&a) {}), [ToRenderer::Freeze { page: 1 }, part(2, 10), tree(2, 2)]);
        assert!(o.is_empty());
    }

    /// Quien contiene un marco tiene que saber de su documento antes del aviso de carga (`onload`
    /// ya ve `contentDocument`): un arbol posterior no quita ni adelanta al que va antes del aviso.
    #[test]
    fn un_arbol_nuevo_no_adelanta_al_aviso_de_carga() {
        let (a, b) = unread();
        fill(&a);
        let mut o = Ordered::default();
        let loaded = ToRenderer::FrameLoaded { page: 2, doc: 1, frame: 1 };
        for m in [tree(2, 1), loaded.clone(), tree(2, 2), tree(2, 3)] {
            assert!(deliver(&mut o, &a, &m));
        }
        // Antes de leer: si faltara alguno, la lectura se quedaria esperandolo.
        assert_eq!(o.q.len(), 3);
        assert_eq!(read(b, 3, || while o.pump_one(&a) {}), [tree(2, 1), loaded, tree(2, 3)]);
        assert!(o.is_empty());
    }

    #[test]
    fn las_colas_se_turnan_con_el_almacen() {
        let (a, b) = unread();
        fill(&a);
        let mut o = Ordered::default();
        let mut s = storage_out::StorageOut::default();
        for _ in 0..8 {
            assert!(deliver(&mut o, &a, &part(1, 1 << 20)));
        }
        s.push_idb(rsm_idb::Client { host: 1, page: 1, doc: 1, ctx: 0 }, vec![7; 32 << 20]);
        let got = read(b, 16, || super::pump(&mut o, &mut s, &a));
        let storage_first = got[..8].iter().filter(|m| matches!(m, ToRenderer::Idb { .. })).count();
        assert!(storage_first >= 2, "el almacen espero a toda la cola: {storage_first}");
    }

    #[test]
    fn cada_cual_paga_lo_que_hace_esperar() {
        let (a, _b) = unread();
        fill(&a);
        let (mut one, mut two) = (Ordered::default(), Ordered::default());
        let books = Accounts::with_limits(3000, 7000);
        let m = part(1, 1000);
        // Lo que manda el renderer 5 se le apunta a el, vaya donde vaya.
        assert!(one.deliver(&a, &m, Payer::Sender(5), &books));
        assert!(two.deliver(&a, &m, Payer::Sender(5), &books));
        assert!(!one.deliver(&a, &end(1), Payer::Sender(7), &Accounts::with_limits(0, 0)));
        assert!(!two.deliver(&a, &part(1, 1500), Payer::Sender(5), &books));
        assert!(books.take_culprits().is_empty(), "un documento que no cabe no expulsa a nadie");
        assert!(!two.deliver(&a, &tree(2, 0), Payer::Sender(5), &Accounts::with_limits(0, 1)));
        let big = ToRenderer::TestEval { page: 1, code: "x".repeat(1500) };
        assert!(!two.deliver(&a, &big, Payer::Sender(5), &books));
        assert_eq!(books.take_culprits(), [5]);
        // Lo propio de quien recibe no lo gasta otro; juntos no pasan del tope de todos, y entonces
        // sale el que mas tiene.
        assert!(one.deliver(&a, &m, Payer::Receiver(1), &books));
        assert!(two.deliver(&a, &m, Payer::Receiver(2), &books));
        assert!(two.deliver(&a, &part(1, 1500), Payer::Receiver(2), &books));
        assert!(!two.deliver(&a, &m, Payer::Sender(3), &books));
        assert_eq!(books.take_culprits(), [2]);
        // Al descartar lo del que mando, se descuenta.
        one.forget_sender(5);
        two.forget_sender(5);
        assert!(two.deliver(&a, &m, Payer::Sender(3), &books));
        drop((one, two));
        assert_eq!(books.ledger().total, 0);
        assert!(books.ledger().owed.is_empty());
    }

    #[test]
    fn quien_no_espera_a_su_ventana_no_la_respeta() {
        let books = Accounts::default();
        // Aunque nada se quede: cuenta hasta que se le devuelve.
        for _ in 0..limits::MESSAGE_WINDOW_COUNT {
            drop(books.receive(5, 1, 1).expect("cabe en la ventana"));
        }
        assert!(books.receive(5, 1, 1).is_none());
        assert_eq!(books.take_credits(), [(5, limits::MESSAGE_WINDOW_COUNT + 1, limits::MESSAGE_WINDOW_COUNT + 1)]);
        // Devuelta, puede mandar otra ventana; lo que aun espera no se le devuelve.
        let held = books.receive(5, limits::MESSAGE_WINDOW_BYTES, 1).expect("cabe tras la devolucion");
        assert!(books.take_credits().is_empty());
        assert!(books.receive(5, limits::MAX_WINDOW_MESSAGE, 1).is_some(), "con la ventana casi llena sale aun un mensaje entero");
        assert!(books.receive(5, limits::MAX_WINDOW_MESSAGE, 1).is_none());
        drop(held);
        books.take_credits();
        assert!(books.ledger().unacked.is_empty());
    }
}
