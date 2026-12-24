//! Los clientes (documentos y workers) de cada particion y origen: quien controla a cada uno,
//! `clients.claim`/`matchAll`/`get` y los mensajes en los dos sentidos.
//!
//! El controlador lo decide siempre este lado: el renderer nunca lo declara. Un cliente en la
//! cache de atras/adelante no retiene versiones ni se ve en `matchAll`; si una activacion o un
//! `claim` le cambian el controlador, se expulsa de la cache (como Chrome).

use super::*;

/// Mensajes pendientes (en vuelo o en cola) de una particion y origen, y sus bytes. Chrome no
/// pone un tope propio; lo que no cabe se descarta, como un `postMessage` a un hilo muerto.
pub const MAX_QUEUED_MESSAGES: usize = 1024;
pub const MAX_QUEUED_BYTES: usize = 64 << 20;
/// De un service worker hacia sus clientes: cada uno admite [`MAX_QUEUED_BYTES`] sin entregar a
/// su pagina y todos los de una particion y origen, el doble. Por debajo de lo que el navegador
/// deja esperar hacia un renderer antes de expulsarlo: la pagina no paga lo que manda el worker.
pub const MAX_UNREAD_BYTES: usize = 2 * MAX_QUEUED_BYTES;
/// Lo que cuenta un mensaje sin entregar, ademas de sus datos.
pub const MESSAGE_COST: usize = 1024;

/// `Client.type`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum ClientKind {
    Window,
    Worker,
    SharedWorker,
}

impl ClientKind {
    pub fn name(self) -> &'static str {
        ["window", "worker", "sharedworker"][self as usize]
    }
}

/// `Client.frameType`.
#[derive(Clone, Copy, PartialEq, Eq, Debug)]
pub enum FrameKind {
    TopLevel,
    Nested,
    Auxiliary,
    None,
}

impl FrameKind {
    pub fn name(self) -> &'static str {
        ["top-level", "nested", "auxiliary", "none"][self as usize]
    }
}

/// Lo que el navegador sabe de un cliente.
#[derive(Clone, Debug)]
pub struct ClientInfo {
    /// Opaco, aleatorio y sin reutilizar: es lo unico que ve el service worker.
    pub id: String,
    /// URL de creacion.
    pub url: Url,
    pub kind: ClientKind,
    pub frame: FrameKind,
    /// Contexto seguro.
    pub secure: bool,
    /// Cargado saltandose el service worker (recarga forzada): nace sin controlador.
    pub bypass: bool,
}

pub(super) struct Cl {
    pub key: Key,
    pub info: ClientInfo,
    pub controller: Option<(RegId, VerId)>,
    pub cached: bool,
    pub focused: bool,
    pub visible: bool,
    /// Orden de creacion.
    seq: u64,
    /// Ultima vez que tuvo el foco (0: nunca).
    focus_seq: u64,
    /// Coste de cada mensaje que va hacia el y aun no entrego, en orden, y su suma.
    unread: VecDeque<usize>,
    unread_bytes: usize,
}

impl Registry {
    /// Un documento o worker nuevo, antes de que ejecute nada. Su controlador es la version
    /// activa del registro que corresponde a su URL; si lo hay, se le avisa. `false`: el
    /// identificador ya esta en uso o la URL no es de su origen (no se apunta).
    pub fn client_added(&mut self, c: Client, key: &Key, info: ClientInfo) -> bool {
        if info.id.is_empty() || info.url.origin().serialize() != key.1 || self.clients.values().any(|x| x.info.id == info.id) {
            return false;
        }
        let controller = match info.secure && !info.bypass {
            true => self.match_reg(key, &info.url).and_then(|r| Some((r, self.regs.get(&r)?.active?))),
            false => None,
        };
        let seq = self.id();
        let (unread, unread_bytes) = (VecDeque::new(), 0);
        let cl = Cl { key: key.clone(), info, controller, cached: false, focused: false, visible: true, seq, focus_seq: 0, unread, unread_bytes };
        self.clients.insert(c, cl);
        if let Some((_, v)) = controller.filter(|_| self.is_window(&c)) {
            self.subs.insert(c, key.clone());
            let it = Item::List(vec![n(op::CONTROLLER), self.ver_desc(Some(v)), Item::Bool(false)]);
            self.send(c, it);
        }
        true
    }

    /// `c` esta apuntado como cliente.
    pub fn has_client(&self, c: &Client) -> bool {
        self.clients.contains_key(c)
    }

    /// Los workers no tienen la API: nada de lo del registro va hacia ellos.
    pub(super) fn is_window(&self, c: &Client) -> bool {
        self.clients.get(c).is_none_or(|x| x.info.kind == ClientKind::Window)
    }

    /// La version que controla a `c`.
    pub fn controller_of(&self, c: &Client) -> Option<VerId> {
        self.clients.get(c)?.controller.map(|x| x.1)
    }

    /// Foco y visibilidad de un documento (`WindowClient`).
    pub fn client_focus(&mut self, c: Client, focused: bool, visible: bool) {
        let seq = if focused { self.id() } else { 0 };
        if let Some(x) = self.clients.get_mut(&c) {
            x.focused = focused;
            x.visible = visible;
            if focused {
                x.focus_seq = seq;
            }
        }
    }

    /// El documento de `c`, y con el sus workers, entra en la cache de atras/adelante o sale de
    /// ella.
    pub fn client_cached(&mut self, c: Client, cached: bool) {
        let mut used = Vec::new();
        for (_, x) in self.clients.iter_mut().filter(|(x, _)| (x.host, x.page, x.doc) == (c.host, c.page, c.doc)) {
            x.cached = cached;
            used.extend(x.controller.map(|x| x.0).filter(|_| cached));
        }
        used.sort_unstable();
        used.dedup();
        for r in used {
            self.released(r);
        }
    }

    /// Algun cliente fuera de la cache usa el registro.
    pub(super) fn in_use(&self, r: RegId) -> bool {
        self.clients.values().any(|x| !x.cached && x.controller.is_some_and(|(x, _)| x == r))
    }

    /// Un registro puede haberse quedado sin clientes: activar lo que espera o, si ya se quito,
    /// borrarlo.
    pub(super) fn released(&mut self, r: RegId) {
        self.try_activate(r);
        self.try_clear(r);
    }

    /// Pasa a `v` el control de `c`; si esta en la cache, se expulsa en vez de avisarle.
    fn take_control(&mut self, c: Client, r: RegId, v: VerId) {
        let Some(x) = self.clients.get_mut(&c) else { return };
        if x.cached {
            self.clients.remove(&c);
            self.subs.remove(&c);
            self.out.push_back(Action::Evict(c));
            return;
        }
        x.controller = Some((r, v));
        let key = x.key.clone();
        if !self.is_window(&c) {
            return;
        }
        self.subs.insert(c, key);
        let it = Item::List(vec![n(op::CONTROLLER), self.ver_desc(Some(v)), Item::Bool(true)]);
        self.send(c, it);
    }

    /// Los clientes de una particion y origen, por orden de creacion.
    fn clients_of(&self, key: &Key) -> Vec<Client> {
        let mut all: Vec<(u64, Client)> = self.clients.iter().filter(|(_, x)| &x.key == key).map(|(c, x)| (x.seq, *c)).collect();
        all.sort_unstable_by_key(|x| x.0);
        all.into_iter().map(|x| x.1).collect()
    }

    /// Al activarse `v`: quien usaba el registro pasa a la version nueva.
    pub(super) fn switch_controller(&mut self, r: RegId, v: VerId) {
        let Some(key) = self.regs.get(&r).map(|x| x.key.clone()) else { return };
        for c in self.clients_of(&key) {
            if self.clients.get(&c).is_some_and(|x| x.controller.is_some_and(|(x, _)| x == r)) {
                self.take_control(c, r, v);
            }
        }
    }

    /// El registro `r` desaparece: sus clientes se quedan sin controlador (los de la cache, fuera).
    pub(super) fn drop_controller(&mut self, r: RegId) {
        let gone: Vec<Client> = self.clients.iter().filter(|(_, x)| x.controller.is_some_and(|(x, _)| x == r)).map(|(c, _)| *c).collect();
        for c in gone {
            if let Some(x) = self.clients.get_mut(&c) {
                x.controller = None;
                if x.cached {
                    self.clients.remove(&c);
                    self.subs.remove(&c);
                    self.out.push_back(Action::Evict(c));
                } else {
                    self.send(c, Item::List(vec![n(op::CONTROLLER), Item::Null, Item::Bool(false)]));
                }
            }
        }
    }

    /// `clients.claim()` de la version `v`.
    pub(super) fn claim(&mut self, c: Client, v: VerId, req: u32) {
        let reg = self.vers.get(&v).map(|x| x.reg);
        let active = reg.filter(|r| self.regs.get(r).is_some_and(|x| x.active == Some(v)));
        let Some(r) = active else {
            return self.send(c, op::error(req, "InvalidStateError", "Failed to execute 'claim' on 'Clients': Only the active worker can claim clients."));
        };
        let Some(key) = self.regs.get(&r).map(|x| x.key.clone()) else { return };
        let mut left = Vec::new();
        for other in self.clients_of(&key) {
            let Some(x) = self.clients.get(&other) else { continue };
            if !x.info.secure || x.controller == Some((r, v)) || self.match_reg(&key, &x.info.url) != Some(r) {
                continue;
            }
            left.extend(x.controller.map(|x| x.0).filter(|o| *o != r));
            self.take_control(other, r, v);
        }
        self.send(c, op::ok(req, Item::Undef));
        for old in left {
            self.released(old);
        }
    }

    fn client_desc(x: &Cl) -> Item {
        Item::List(vec![
            Item::str(&x.info.id),
            Item::str(x.info.url.as_str()),
            Item::str(x.info.kind.name()),
            Item::str(x.info.frame.name()),
            Item::Bool(x.focused),
            Item::Bool(x.visible),
        ])
    }

    /// `clients.matchAll({includeUncontrolled, type})` de la version `v`: las ventanas primero,
    /// la ultima con foco delante; luego el orden de creacion.
    pub(super) fn match_all(&mut self, c: Client, key: &Key, v: VerId, req: u32, all: bool, kind: &str) {
        let mut found: Vec<&Cl> = self
            .clients
            .values()
            .filter(|x| &x.key == key && !x.cached && x.info.secure)
            .filter(|x| all || x.controller.is_some_and(|(_, w)| w == v))
            .filter(|x| kind == "all" || kind == x.info.kind.name())
            .collect();
        found.sort_by_key(|x| (x.info.kind != ClientKind::Window, u64::MAX - x.focus_seq, x.seq));
        let list = Item::List(found.into_iter().map(Self::client_desc).collect());
        self.send(c, op::ok(req, list));
    }

    fn client_by_id(&self, key: &Key, id: &str) -> Option<(Client, &Cl)> {
        self.clients.iter().find(|(_, x)| &x.key == key && !x.cached && x.info.secure && x.info.id == id).map(|(c, x)| (*c, x))
    }

    /// `clients.get(id)`.
    pub(super) fn client_get(&mut self, c: Client, key: &Key, req: u32, id: &str) {
        let v = self.client_by_id(key, id).map_or(Item::Undef, |x| Self::client_desc(x.1));
        self.send(c, op::ok(req, v));
    }

    /// `client.postMessage()` de la version `v`. A un cliente que no es de su origen y particion,
    /// o que ya no esta, no llega nada.
    /// Lo que no cabe en los topes de lo que va sin entregar se descarta: una pagina lenta o
    /// parada no hace crecer la memoria.
    pub(super) fn client_post(&mut self, key: &Key, v: VerId, id: &str, message: &[Item]) {
        let Some((data @ Item::Bytes(bytes), ports)) = message.split_first() else { return };
        let Some(to) = self.client_by_id(key, id).filter(|x| x.1.info.kind == ClientKind::Window).map(|x| x.0) else { return };
        let cost = bytes.len() + MESSAGE_COST;
        let total: usize = self.clients.values().filter(|x| &x.key == key).map(|x| x.unread_bytes).sum();
        let Some(x) = self.clients.get_mut(&to) else { return };
        // Un solo mensaje del tamano maximo cabe.
        if x.unread_bytes + cost > MAX_QUEUED_BYTES + MESSAGE_COST || total + cost > MAX_UNREAD_BYTES + MESSAGE_COST {
            return;
        }
        x.unread.push_back(cost);
        x.unread_bytes += cost;
        let mut it = vec![n(op::MESSAGE), self.ver_desc(Some(v)), data.clone()];
        it.extend_from_slice(ports);
        self.send(to, Item::List(it));
    }

    /// La pagina de `c` recibio sus `count` mensajes mas antiguos.
    pub(super) fn delivered(&mut self, c: Client, count: u32) {
        let Some(x) = self.clients.get_mut(&c) else { return };
        for _ in 0..count {
            let Some(cost) = x.unread.pop_front() else { return };
            x.unread_bytes -= cost;
        }
    }

    /// Mensajes pendientes de una particion y origen: cuantos y sus bytes.
    fn queued_of(&self, key: &Key) -> (usize, usize) {
        self.vers.values().filter(|x| self.regs.get(&x.reg).is_some_and(|r| &r.key == key)).flat_map(|x| x.events.values()).fold((0, 0), |(n, bytes), e| {
            match &e.kind {
                EvKind::Message { data, .. } => (n + 1, bytes + data.len()),
                _ => (n, bytes),
            }
        })
    }

    /// `serviceWorker.postMessage()`: un evento `message` en la version `to`. El origen del
    /// mensaje lo pone este lado.
    pub(super) fn post(&mut self, caller: &Caller<'_>, to: VerId, message: &[Item]) {
        let Some((Item::Bytes(bytes), ports)) = message.split_first() else { return };
        let ports = ports.first().cloned().map(Arc::new);
        let same = self.vers.get(&to).is_some_and(|x| x.state != State::Redundant && self.regs.get(&x.reg).is_some_and(|r| &r.key == caller.key));
        let source = match caller.worker {
            Some(v) => Some(Item::List(vec![Item::str("serviceworker"), self.ver_desc(Some(v))])),
            None => self.clients.get(&caller.client).map(|x| Item::List(vec![Item::str("client"), Self::client_desc(x)])),
        };
        let (Some(source), true) = (source, same) else { return };
        let (count, total) = self.queued_of(caller.key);
        if count >= MAX_QUEUED_MESSAGES || total + bytes.len() > MAX_QUEUED_BYTES {
            return;
        }
        // Un service worker (a si mismo o a otro) no se alarga la vida con mensajes.
        let limit = caller.worker.and_then(|v| self.vers.get(&v)).map(|x| x.events.values().filter_map(|e| e.deadline).max().unwrap_or(x.idle_until));
        self.dispatch(to, EvKind::Message { source: Arc::new(source), data: Arc::new(bytes.clone()), ports }, limit);
    }

    /// Los clientes que `v` controla reciben su descripcion de ahora. La de una redundante no
    /// hace falta: detras llega su relevo o ninguno.
    pub(super) fn refresh_controlled(&mut self, v: VerId) {
        if self.vers.get(&v).is_none_or(|x| x.state == State::Redundant) {
            return;
        }
        let mut to: Vec<Client> = self.clients.iter().filter(|(_, x)| !x.cached && x.controller.is_some_and(|(_, w)| w == v)).map(|(c, _)| *c).collect();
        to.sort_by_key(|c| (c.host, c.page, c.doc, c.ctx));
        for c in to {
            let it = Item::List(vec![n(op::CONTROLLER_STATE), self.ver_desc(Some(v))]);
            self.send(c, it);
        }
    }
}
