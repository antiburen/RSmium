//! Archivos elegidos (`<input type=file>`): el selector, los permisos de lectura y los cuerpos que
//! llevan archivos. El renderer solo conoce numeros ([`rsm_files`]); lo que toca el disco va en
//! sus hilos y el resultado vuelve por el buzon ([`FilesDone`]).

use crate::delivery::Payer;
use crate::host::broker;
use crate::host::{Frozen, HostMsg, PageEvent, Processes, push_console};
use crate::uploads::{Arrived, Id, Waiting};
use rsm_files::{Chosen, Part, ReadError, Readers};
use rsm_net::uploads::Reserved;
use rsm_protocol::{Bytes, Disposition, DocumentId, FileInfo, FileSpan, NetErrorCode, PageId, RequestId, ToBrowser, ToRenderer, limits};
use rsm_url::Site;
use std::collections::{HashMap, HashSet, VecDeque};
use std::path::PathBuf;
use std::sync::Arc;
use std::sync::atomic::{AtomicBool, AtomicUsize, Ordering};

/// Lecturas y cuerpos en marcha de un renderer, como mucho.
const MAX_PENDING: u32 = 4096;
/// Bytes de lecturas que un renderer tiene empezadas y cuya respuesta aun no ha salido hacia el,
/// como mucho: las demas esperan su turno.
const MAX_UNSENT_READ: usize = 16 << 20;
/// Bytes de cuerpos que llegaron dentro de su mensaje y esperan sitio, por renderer.
const MAX_HELD_INLINE: usize = 32 << 20;
/// Cuerpo con archivos que se junta en memoria: hasta lo que puede ver un service worker. Los
/// mayores se leen del disco mientras salen.
const MAX_JOINED: u64 = (rsm_sw::op::MAX_MESSAGE - (1 << 20)) as u64;

/// Un cuerpo que se lee del disco, para la red.
#[derive(Debug)]
struct FromDisk(Arc<rsm_files::Pieces>);

impl rsm_net::BodySource for FromDisk {
    fn len(&self) -> u64 {
        self.0.len()
    }

    fn open(&self) -> std::io::Result<Box<dyn std::io::Read + Send>> {
        Ok(Box::new(self.0.reader()))
    }
}

/// Lo que le falta a una peticion con archivos para tener su cuerpo.
pub(crate) struct Join {
    sources: Vec<(FileSpan, Arc<rsm_files::Source>)>,
    /// El cuerpo que llego dentro del mensaje (vacio si llega en trozos).
    inline: Vec<u8>,
    pub ticket: u64,
}

/// Una lectura que espera su turno.
struct Read {
    page: PageId,
    doc: DocumentId,
    request: RequestId,
    source: Arc<rsm_files::Source>,
    offset: u64,
    len: u32,
}

#[derive(Default)]
struct Reads {
    /// Bytes empezados a leer y aun sin salir hacia el renderer.
    unsent: Arc<AtomicUsize>,
    waiting: VecDeque<Read>,
}

/// El sitio que ocupa una lectura, hasta que su respuesta sale hacia el renderer o se descarta.
pub(crate) struct Unsent {
    count: Arc<AtomicUsize>,
    len: usize,
    /// Hay otras esperando: que haya una vuelta que empiece las que quepan.
    wake: Box<dyn Fn() + Send + Sync>,
}

impl Drop for Unsent {
    fn drop(&mut self) {
        self.count.fetch_sub(self.len, Ordering::Relaxed);
        (self.wake)();
    }
}

/// Lo que un hilo de lectura termino.
pub(crate) enum FilesDone {
    /// Contesto el selector `chooser` desde otro hilo.
    Picked {
        chooser: u32,
        paths: Option<Vec<PathBuf>>,
    },
    /// Lo elegido en el selector `chooser`, ya descrito; `None` si no se pudo.
    Chosen {
        chooser: u32,
        files: Option<Vec<Chosen>>,
    },
    Read {
        host: u32,
        message: ToRenderer,
        room: Unsent,
    },
    /// La peticion `message` con su cuerpo ya junto, que ocupa su sitio en el presupuesto de
    /// subidas. `ticket`: el de su turno.
    Body {
        host: u32,
        message: ToBrowser,
        gesture: bool,
        ticket: u64,
        body: Result<rsm_net::Body, ReadError>,
    },
}

/// Un selector abierto.
struct Chooser {
    id: u32,
    page: PageId,
    doc: DocumentId,
    request: u32,
    multiple: bool,
    directory: bool,
    origin: String,
    /// Corta el recorrido de la carpeta.
    cancel: Arc<AtomicBool>,
    /// La carpeta recorrida, a la espera de que el usuario la confirme.
    found: Option<Vec<Chosen>>,
}

#[derive(Default)]
pub(crate) struct Files {
    /// Cada permiso, del documento que pidio elegir.
    grants: rsm_files::Grants<(PageId, DocumentId)>,
    readers: Readers,
    /// Uno por pestana.
    choosers: HashMap<PageId, Chooser>,
    last_chooser: u32,
    pending: HashMap<u32, u32>,
    /// Las lecturas de cada renderer.
    reads: HashMap<u32, Reads>,
    /// Peticiones que esperan su cuerpo: las que ya no estan aqui se abandonaron.
    waiting: HashSet<u64>,
    /// De ellas, la navegacion de cada pestana y los `fetch` de cada pagina.
    navigations: HashMap<PageId, u64>,
    fetches: HashMap<(PageId, RequestId), u64>,
    ticket: u64,
}

/// Los rangos de archivo que lleva el cuerpo de la peticion.
fn spans(m: &ToBrowser) -> &[FileSpan] {
    match m {
        ToBrowser::Fetch { files, .. } | ToBrowser::Navigate { files, .. } | ToBrowser::NavigateFrame { files, .. } => files,
        _ => &[],
    }
}

pub(crate) fn has_files(m: &ToBrowser) -> bool {
    !spans(m).is_empty()
}

/// Quita de la peticion sus rangos y su cuerpo, y devuelve los dos.
fn take_body(m: &mut ToBrowser) -> (Vec<FileSpan>, Option<Vec<u8>>) {
    match m {
        ToBrowser::Fetch { files, body, .. } => (std::mem::take(files), body.take().map(|b| b.0)),
        ToBrowser::Navigate { files, body, .. } | ToBrowser::NavigateFrame { files, body, .. } => (std::mem::take(files), body.take().map(|b| b.0)),
        _ => (Vec::new(), None),
    }
}

/// `raw` con cada rango de `files` puesto en su sitio.
fn parts(raw: &[u8], files: Vec<(FileSpan, Arc<rsm_files::Source>)>) -> Vec<Part> {
    let (mut out, mut at) = (Vec::new(), 0);
    for (span, source) in files {
        let next = usize::try_from(span.at).map_or(raw.len(), |n| n.min(raw.len()));
        if next > at {
            out.push(Part::Bytes(raw[at..next].into()));
            at = next;
        }
        out.push(Part::File { source, offset: span.offset, len: span.len });
    }
    if raw.len() > at {
        out.push(Part::Bytes(raw[at..].into()));
    }
    out
}

/// El cuerpo de `pieces` en su sitio: junto en memoria o, si es grande, para leerlo al enviarlo.
fn join(pieces: Vec<Part>, room: Reserved) -> Result<rsm_net::Body, ReadError> {
    let total = pieces.iter().fold(0u64, |n, p| {
        n.saturating_add(match p {
            Part::Bytes(b) => b.len() as u64,
            Part::File { len, .. } => *len,
        })
    });
    if total <= MAX_JOINED {
        return rsm_files::assemble(&pieces).map(|data| room.body(data));
    }
    rsm_files::Pieces::new(pieces).map(|p| room.stream(Arc::new(FromDisk(Arc::new(p)))))
}

fn page_of(m: &ToBrowser) -> Option<PageId> {
    match m {
        ToBrowser::Fetch { page, .. } | ToBrowser::Navigate { page, .. } | ToBrowser::NavigateFrame { page, .. } => Some(*page),
        _ => None,
    }
}

fn info(id: u64, f: &Chosen) -> FileInfo {
    FileInfo { id, name: f.name.clone(), relative: f.relative.clone(), size: f.source.size, modified: f.modified_ms() as i64, mime: f.mime().into() }
}

impl Processes {
    /// El documento `doc` de `page` pide el selector de archivos.
    pub(crate) fn on_file_choose(&mut self, m: ToBrowser, out: &mut Vec<PageEvent>) {
        let ToBrowser::FileChoose { page, doc, request, multiple, directory, accept } = m else { return };
        let top = self.top_of(page);
        let shown = self.pages.get(&top).is_some_and(|p| p.visible);
        let free = !self.files.choosers.contains_key(&top);
        let above = self.pages.get(&page).and_then(|p| p.tree.link.as_ref()).and_then(|_| self.pages.get(&top)?.ctx.as_ref()).map(|c| c.origin.clone());
        let activation = self.cfg.user_activation;
        // Como Chrome: con una pulsacion reciente, que se gasta, y en la pestana que se ve.
        let allowed = self.pages.get_mut(&page).filter(|p| shown && free && p.frozen == Frozen::No).and_then(|p| {
            let input = p.last_input.filter(|t| t.elapsed() < activation && p.chooser_input != Some(*t))?;
            let ctx = p.ctx.as_ref()?;
            let speaker = crate::host::dialogs::speaker(above.as_ref(), &ctx.url, &ctx.origin);
            p.chooser_input = Some(input);
            Some(speaker)
        });
        let Some((origin, embedded)) = allowed else {
            self.send_page(page, ToRenderer::FileChosen { page, doc, request, files: None, more: false });
            return;
        };
        self.files.last_chooser = self.files.last_chooser.wrapping_add(1);
        let id = self.files.last_chooser;
        let origin = origin.serialize();
        let chooser = Chooser { id, page, doc, request, multiple, directory, origin: origin.clone(), cancel: Arc::default(), found: None };
        self.files.choosers.insert(top, chooser);
        out.push(PageEvent::FileChooser { page: top, chooser: id, multiple, directory, accept, origin, embedded });
    }

    fn chooser(&self, id: u32) -> Option<(PageId, &Chooser)> {
        self.files.choosers.iter().find(|(_, c)| c.id == id).map(|(top, c)| (*top, c))
    }

    /// Si el selector `chooser` sigue esperando: su documento no se ha ido.
    pub fn file_chooser_waiting(&self, chooser: u32) -> bool {
        self.chooser(chooser).is_some()
    }

    /// Para contestar al selector `chooser` desde otro hilo (como [`Self::files_chosen`]).
    pub fn file_chooser_reply(&self, chooser: u32) -> impl FnOnce(Option<Vec<PathBuf>>) + Send + 'static {
        let inbox = self.inbox.clone();
        move |paths| inbox.push(HostMsg::Files(FilesDone::Picked { chooser, paths }))
    }

    /// Lo que el usuario eligio en el selector `chooser` (la carpeta, si era de carpeta); `None`
    /// o nada: se cerro sin elegir.
    pub fn files_chosen(&mut self, chooser: u32, paths: Option<Vec<PathBuf>>) {
        let Some((top, c)) = self.chooser(chooser) else { return };
        let Some(mut paths) = paths.filter(|p| !p.is_empty()) else { return self.close_chooser(top, None) };
        let (directory, cancel, host) = (c.directory, c.cancel.clone(), self.pages.get(&c.page).map_or(0, |p| p.host));
        paths.truncate(if c.multiple { rsm_files::MAX_FILES } else { 1 });
        if !self.files.readers.available() {
            return self.close_chooser(top, None);
        }
        let inbox = self.inbox.clone();
        self.files.readers.run(host, move || {
            let files = if directory { rsm_files::folder(&paths[0], &cancel) } else { Some(paths.iter().filter_map(|p| rsm_files::describe(p)).collect()) };
            inbox.push(HostMsg::Files(FilesDone::Chosen { chooser, files }));
        });
    }

    /// El usuario acepta (o no) subir los archivos de la carpeta que eligio.
    pub fn folder_confirmed(&mut self, chooser: u32, accepted: bool) {
        let Some((top, _)) = self.chooser(chooser) else { return };
        let found = self.files.choosers.get_mut(&top).and_then(|c| c.found.take());
        self.close_chooser(top, found.filter(|_| accepted));
    }

    /// Contesta al documento y cierra el selector de la pestana `top`.
    fn close_chooser(&mut self, top: PageId, files: Option<Vec<Chosen>>) {
        let Some(c) = self.files.choosers.remove(&top) else { return };
        c.cancel.store(true, Ordering::Relaxed);
        let (page, doc, request) = (c.page, c.doc, c.request);
        if self.pages.get(&page).is_none_or(|p| p.doc != doc) {
            return;
        }
        let Some(files) = files else {
            self.send_page(page, ToRenderer::FileChosen { page, doc, request, files: None, more: false });
            return;
        };
        // Un nombre o una ruta que no caben en el mensaje: ese archivo no se da.
        let mut left: Vec<FileInfo> = files
            .iter()
            .filter(|f| f.name.len() <= limits::MAX_FILE_NAME && f.relative.len() <= limits::MAX_FILE_NAME)
            .map(|f| info(self.files.grants.add((page, doc), f), f))
            .collect();
        loop {
            let rest = left.split_off(left.len().min(limits::MAX_CHOSEN_BATCH));
            let more = !rest.is_empty();
            self.send_page(page, ToRenderer::FileChosen { page, doc, request, files: Some(left), more });
            if !more {
                return;
            }
            left = rest;
        }
    }

    /// El permiso `file` si lo puede usar el renderer `host`: es de un documento actual suyo.
    fn granted(&self, host: u32, file: u64) -> Option<Arc<rsm_files::Source>> {
        self.files.grants.get(file, |(page, doc)| self.pages.get(&page).is_some_and(|p| p.host == host && p.doc == doc))
    }

    fn file_job(&mut self, host: u32) -> bool {
        let n = self.files.pending.entry(host).or_default();
        if *n >= MAX_PENDING {
            return false;
        }
        *n += 1;
        true
    }

    fn file_job_done(&mut self, host: u32) {
        if let Some(n) = self.files.pending.get_mut(&host) {
            *n = n.saturating_sub(1);
        }
    }

    /// Un trozo de archivo. Toda peticion se contesta: el renderer puede estar esperando.
    pub(crate) fn on_file_read(&mut self, host: u32, m: ToBrowser) {
        let ToBrowser::FileRead { page, doc, request, file, offset, len } = m else { return };
        let source = self.granted(host, file);
        let Some(source) = source.filter(|_| self.file_job(host)) else {
            self.send(host, ToRenderer::FileData { page, doc, request, data: None });
            return;
        };
        self.files.reads.entry(host).or_default().waiting.push_back(Read { page, doc, request, source, offset, len });
        self.start_reads(host);
    }

    /// Empieza las lecturas de `host` que caben en lo que aun no ha salido hacia el.
    fn start_reads(&mut self, host: u32) {
        loop {
            let Some(reads) = self.files.reads.get_mut(&host) else { return };
            let unsent = reads.unsent.load(Ordering::Relaxed);
            let fits = |r: &Read| unsent == 0 || unsent.saturating_add(r.len as usize) <= MAX_UNSENT_READ;
            if !reads.waiting.front().is_some_and(fits) {
                return;
            }
            let Some(Read { page, doc, request, source, offset, len }) = reads.waiting.pop_front() else { return };
            let count = reads.unsent.clone();
            // De un documento que ya se fue no se toca el disco, pero se contesta.
            if self.pages.get(&page).is_none_or(|p| p.doc != doc) || !self.files.readers.available() {
                self.file_job_done(host);
                self.send(host, ToRenderer::FileData { page, doc, request, data: None });
                continue;
            }
            count.fetch_add(len as usize, Ordering::Relaxed);
            let wake = self.inbox.clone();
            let room = Unsent { count, len: len as usize, wake: Box::new(move || wake.wake()) };
            let inbox = self.inbox.clone();
            self.files.readers.run(host, move || {
                let part = Part::File { source, offset, len: u64::from(len) };
                let data = rsm_files::assemble(&[part]).ok().map(Bytes);
                let message = ToRenderer::FileData { page, doc, request, data };
                inbox.push(HostMsg::Files(FilesDone::Read { host, message, room }));
            });
        }
    }

    /// Aparta sitio en el presupuesto de subidas para una peticion con archivos; con el sitio (y
    /// lo que mande detras, si `announced`), se junta su cuerpo y sigue como las demas.
    pub(crate) fn file_body(&mut self, host: u32, page: PageId, doc: DocumentId, mut message: ToBrowser, announced: Option<(RequestId, u64)>) {
        let (spans, body) = take_body(&mut message);
        let inline = body.unwrap_or_default();
        let length = announced.map_or(0, |a| a.1);
        let total = spans.iter().fold(length + inline.len() as u64, |n, s| n.saturating_add(s.len));
        // Lo apartado es la memoria que ocupara: entero si se junta; si no, lo que manda la pagina
        // y los pocos trozos que se leen por delante de la red.
        let room = if total > MAX_JOINED { length + inline.len() as u64 + rsm_net::STREAM_MEMORY } else { total };
        let sources: Option<Vec<_>> = spans.iter().map(|s| self.granted(host, s.file).map(|source| (*s, source))).collect();
        let held: usize = self.uploads.tags(host).filter_map(|w| w.join.as_ref()).map(|j| j.inline.len()).sum();
        let busy = self.uploads.count(|k| k.0 == page) >= broker::MAX_FETCHES_PER_PAGE || held + inline.len() > MAX_HELD_INLINE;
        let Some(p) = self.pages.get(&page) else { return };
        let Some(site) = p.ctx.as_ref().map(|c| Site::from_origin(&c.origin)) else { return };
        let gesture = p.last_input.is_some_and(|t| t.elapsed() < self.cfg.user_activation);
        let why = if !self.uploads.fits(room) { "cuerpo demasiado grande" } else { "demasiadas a la vez" };
        let fits = !busy && self.uploads.fits(room);
        let Some(sources) = sources.filter(|_| fits) else {
            let why = if fits { "archivo no concedido" } else { why };
            return match announced {
                Some((request, _)) => self.upload_refused(host, (page, Id::Request(request)), &message, why),
                None => self.file_body_failed(host, page, &message, why),
            };
        };
        self.files.ticket += 1;
        let ticket = self.files.ticket;
        self.files.waiting.insert(ticket);
        match &message {
            ToBrowser::Navigate { disposition: Disposition::CurrentTab, .. } => {
                if let Some(old) = self.files.navigations.insert(page, ticket) {
                    self.drop_join(page, old);
                }
            }
            ToBrowser::Fetch { request, .. } => {
                self.files.fetches.insert((page, *request), ticket);
            }
            _ => {}
        }
        let key = (page, announced.map_or(Id::Joined(ticket), |a| Id::Request(a.0)));
        let join = Some(Join { sources, inline, ticket });
        self.uploads.push_join(key, host, site, length, room, Waiting { doc, message, gesture, join });
        self.uploads_admit();
    }

    /// La peticion ya tiene su sitio y lo que venia de quien la pide: se juntan los archivos.
    pub(crate) fn file_join(&mut self, host: u32, waiting: Waiting, raw: Vec<u8>, room: Reserved) {
        let Waiting { message, gesture, join: Some(Join { sources, inline, ticket }), .. } = waiting else { return };
        let Some(page) = page_of(&message) else { return };
        // Abandonada: al soltar `room` se devuelve su sitio.
        if !self.files.waiting.contains(&ticket) {
            return;
        }
        if !self.files.readers.available() || !self.file_job(host) {
            self.files.waiting.remove(&ticket);
            return self.file_body_failed(host, page, &message, "demasiadas a la vez o sin hilos para leer");
        }
        let raw = if raw.is_empty() { inline } else { raw };
        let inbox = self.inbox.clone();
        self.files.readers.run(host, move || {
            let pieces = parts(&raw, sources);
            drop(raw);
            let body = join(pieces, room);
            inbox.push(HostMsg::Files(FilesDone::Body { host, message, gesture, ticket, body }));
        });
    }

    /// Una peticion con archivos que ya no va a hacerse: deja de esperar su sitio.
    fn drop_join(&mut self, page: PageId, ticket: u64) {
        self.files.waiting.remove(&ticket);
        // Las que llegan en trozos las suelta quien corta la subida.
        self.uploads.cancel((page, Id::Joined(ticket)));
    }

    /// La subida de una peticion se retiro sin hacerse.
    pub(crate) fn forget_join(&mut self, waiting: &Waiting) {
        if let Some(&Join { ticket, .. }) = waiting.join.as_ref() {
            self.files.waiting.remove(&ticket);
            self.files.navigations.retain(|_, t| *t != ticket);
            self.files.fetches.retain(|_, t| *t != ticket);
        }
    }

    fn file_body_failed(&mut self, host: u32, page: PageId, message: &ToBrowser, why: &str) {
        if let ToBrowser::Fetch { request, .. } = message {
            self.send(host, ToRenderer::NetEnd { page, request: *request, error: Some(NetErrorCode::Failed), body: None });
        }
        if let Some(p) = self.pages.get_mut(&page) {
            push_console(p, format!("envio con archivos rechazado: {why}"));
        }
    }

    /// Otra navegacion de la pestana (o pararla) sustituye a la que aun junta su cuerpo.
    pub(crate) fn drop_file_navigation(&mut self, page: PageId) {
        if let Some(ticket) = self.files.navigations.remove(&page) {
            self.drop_join(page, ticket);
            self.uploads_admit();
        }
    }

    /// La pagina abandono un `fetch` que aun junta su cuerpo.
    pub(crate) fn cancel_file_fetch(&mut self, page: PageId, request: RequestId) {
        if let Some(ticket) = self.files.fetches.remove(&(page, request)) {
            self.drop_join(page, ticket);
            self.uploads_admit();
        }
    }

    pub(crate) fn files_done(&mut self, done: FilesDone, out: &mut Vec<PageEvent>) {
        match done {
            FilesDone::Picked { chooser, paths } => self.files_chosen(chooser, paths),
            FilesDone::Read { host, message, room } => {
                self.file_job_done(host);
                // Ocupa su sitio mientras espere en la cola del renderer.
                if self.hosts.contains_key(&host) {
                    self.deliver_credited(host, &message, Payer::Receiver(host), Some(Arc::new(room)));
                }
            }
            FilesDone::Chosen { chooser, files } => {
                let Some((top, c)) = self.chooser(chooser) else { return };
                let (directory, origin) = (c.directory, c.origin.clone());
                match files {
                    // Una carpeta se confirma antes de darla, salvo vacia.
                    Some(f) if directory && !f.is_empty() => {
                        out.push(PageEvent::FolderConfirm { page: top, chooser, count: f.len(), origin });
                        if let Some(c) = self.files.choosers.get_mut(&top) {
                            c.found = Some(f);
                        }
                    }
                    files => self.close_chooser(top, files),
                }
            }
            FilesDone::Body { host, message, gesture, ticket, body } => {
                self.file_job_done(host);
                self.files.navigations.retain(|_, t| *t != ticket);
                self.files.fetches.retain(|_, t| *t != ticket);
                let Some(page) = page_of(&message) else { return };
                // Abandonada, o ya no hay quien la pidio.
                if !self.files.waiting.remove(&ticket) || self.pages.get(&page).is_none_or(|p| p.host != host) {
                    return;
                }
                match body {
                    Ok(body) => {
                        self.arrived = Some(Arrived { body, gesture });
                        self.on_page_message(host, message, None, out);
                        self.arrived = None;
                    }
                    Err(ReadError::NotReadable) => self.file_body_failed(host, page, &message, "un archivo cambio o ya no esta"),
                    Err(ReadError::NoMemory) => self.file_body_failed(host, page, &message, "sin memoria"),
                }
            }
        }
    }

    /// En cada vuelta: fuera los selectores y permisos de los documentos que ya no estan.
    pub(crate) fn files_tick(&mut self) {
        if !self.files.choosers.is_empty() {
            let gone: Vec<PageId> =
                self.files.choosers.iter().filter(|(_, c)| self.pages.get(&c.page).is_none_or(|p| p.doc != c.doc)).map(|(top, _)| *top).collect();
            for top in gone {
                self.close_chooser(top, None);
            }
        }
        if !self.files.grants.is_empty() {
            let pages = &self.pages;
            self.files.grants.retain(|(page, doc)| pages.get(&page).is_some_and(|p| p.doc == doc));
        }
        self.files.pending.retain(|host, _| self.hosts.contains_key(host));
        self.files.reads.retain(|host, _| self.hosts.contains_key(host));
        let ready: Vec<u32> = self.files.reads.iter().filter(|(_, r)| !r.waiting.is_empty()).map(|(host, _)| *host).collect();
        for host in ready {
            self.start_reads(host);
        }
    }
}

/// Ganchos de las pruebas de integracion.
#[cfg(feature = "pruebas")]
impl Processes {
    /// De las lecturas del renderer de `page`: bytes empezados que aun no han salido hacia el, y
    /// cuantas esperan turno.
    pub fn file_reads(&self, page: PageId) -> (usize, usize) {
        let reads = self.pages.get(&page).and_then(|p| self.files.reads.get(&p.host));
        reads.map_or((0, 0), |r| (r.unsent.load(Ordering::Relaxed), r.waiting.len()))
    }

    /// Peticiones de `page` que esperan su cuerpo o su sitio en el presupuesto de subidas.
    pub fn uploads_waiting(&self, page: PageId) -> usize {
        self.uploads.count(|k| k.0 == page)
    }
}
