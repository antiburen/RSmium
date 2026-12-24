//! Mensajes en ambos sentidos, con codificacion versionada y validacion semantica.

use crate::autofill::{AutofillField, FieldRole, SubmittedForm};
use crate::capture::{CaptureEvent, CaptureOp, MAX_DEVICES};
use crate::credentials::{CredentialsEvent, CredentialsOp};
use crate::devices::{DeviceEvent, DeviceOp};
use crate::types::*;
use crate::wire::{Bytes, DecodeError, Reader, Wire, Writer};
use crate::wire_enum;
use crate::{EXIT_UNREADABLE, PROTOCOL_VERSION, limits};

wire_enum! {
    // Etiquetas reservadas por area, iguales en los dos sentidos: un mensaje nuevo toma la
    // siguiente libre del rango de su area. Un area nueva reserva aqui el siguiente bloque libre
    // de 100 a partir de 200 (`cargo x comprobar` falla si dos rangos se solapan, si una etiqueta
    // se repite o si queda fuera de los rangos). No se renumera: cambiar una etiqueta obliga a
    // subir `PROTOCOL_VERSION`. Si un area se llena, se le anade otro rango (`120..=129: marcos`).
    // rango 1..=47: nucleo (paginas, documentos, red, entrada, dialogos, medios)
    // rango 48..=59: cache de ida y vuelta
    // rango 60..=89: marcos y mensajes entre ventanas
    // rango 90..=99: autorrelleno y formularios
    // rango 100..=109: WebSocket
    // rango 110..=119: IndexedDB
    // rango 200..=299: modo de prueba y diagnostico
    // rango 300..=399: WebGL
    // rango 400..=499: Cache Storage (400..=409) y coordinacion entre pestanas, BroadcastChannel y
    // Web Locks (410..=419)
    // rango 500..=599: claves de acceso (WebAuthn)
    // rango 600..=609: service workers
    // rango 700..=799: SharedWorker
    // rango 800..=899: subidas y archivos
    // rango 900..=999: camara y microfono
    // rango 1200..=1299: dispositivos
    /// Del navegador al renderer.
    pub enum ToRenderer {
        /// Primer mensaje tras `Hello`. `font_index` es el indice de caras de `rsm_text::db::encode_index`.
        Init = 1 { version: u16, font_index: Bytes, font_files: u32, scheme: ColorScheme, locale: String },
        CreatePage = 2 { page: PageId, width: u32, height: u32, scale: f32, zoom: f32, visible: bool },
        ClosePage = 3 { page: PageId },
        /// Superficie compartida (ver [`SurfaceLayout`]); `handle` es valido en el renderer.
        Surface = 4 { page: PageId, surface: u32, handle: u64, width: u32, height: u32 },
        /// El navegador ya copio el buffer `buffer`: el renderer puede reutilizarlo.
        SurfaceAck = 5 { page: PageId, surface: u32, buffer: u8 },
        /// Empieza un documento nuevo en la pagina.
        LoadDocument = 6 { page: PageId, doc: DocumentId, response: ResponseHead, secure_context: bool },
        DocumentData = 7 { page: PageId, doc: DocumentId, data: Bytes },
        DocumentEnd = 8 { page: PageId, doc: DocumentId, error: Option<NetErrorCode> },
        // `timing` en caja: este mensaje viaja dentro de enums que se mueven por valor.
        NetResponse = 9 { page: PageId, request: RequestId, head: ResponseHead, timing: Box<ResourceTiming> },
        NetData = 10 { page: PageId, request: RequestId, data: Bytes },
        /// `body`: fin y tamanos (Resource Timing) si termino bien.
        NetEnd = 11 { page: PageId, request: RequestId, error: Option<NetErrorCode>, body: Option<BodyTiming> },
        /// La peticion `request` no siguio una redireccion porque la CSP (`connect-src`) no deja
        /// conectar con su destino. `blocked`: solo el origen de ese destino. Le sigue su `NetEnd`.
        NetBlocked = 35 { page: PageId, request: RequestId, blocked: String },
        /// `doc` es el documento que el usuario veia: si el renderer ya tiene otro, lo que haria algo en
        /// el se descarta ([`InputEvent::acts_on_document`]).
        Input = 12 { page: PageId, doc: DocumentId, event: InputEvent },
        Resize = 13 { page: PageId, width: u32, height: u32, scale: f32 },
        Visibility = 14 { page: PageId, visible: bool },
        Find = 15 { page: PageId, find_id: u32, text: String, forward: bool, match_case: bool, find_next: bool },
        StopFind = 16 { page: PageId, action: StopFindAction },
        Zoom = 17 { page: PageId, factor: f32 },
        Stop = 18 { page: PageId },
        /// `data`: contenido del portapapeles para `Paste` (vacio en las demas ordenes).
        Edit = 19 { page: PageId, command: EditCommand, command_id: u32, data: ClipboardData },
        /// Trozo de los pixeles de la imagen que acompana al siguiente `Edit` o `ClipboardReply`.
        ClipboardPixels = 420 { page: PageId, data: Bytes },
        /// Respuesta a `ClipboardRead`, o a un `ClipboardWrite` con `request`. `doc` y `request` son
        /// los de la peticion; `data`, lo leido.
        ClipboardReply = 421 { page: PageId, doc: DocumentId, request: u32, status: ClipboardStatus, data: ClipboardData },
        /// Respuesta a `FontRequest`: `(handle, longitud)` de una seccion compartida de solo
        /// lectura con el archivo, valida en el renderer; `None` si no existe. `frozen`: el
        /// navegador mantiene el archivo abierto sin que nadie pueda cambiarlo, y el renderer
        /// puede usarlo sin copiarlo.
        FontData = 20 { file: u32, shared: Option<(u64, u64)>, frozen: bool },
        DialogReply = 21 { page: PageId, dialog: u32, accepted: bool, text: Option<String> },
        PermissionReply = 22 { page: PageId, request: RequestId, granted: Option<bool> },
        /// Cambio lo decidido sobre los permisos que ve el documento (ver `decisions`):
        /// `PermissionStatus.state` y su `change`.
        PermissionStates = 40 { page: PageId, permissions: u32 },
        /// Lista de dispositivos y `devicechange` del documento `doc`.
        Capture = 900 { page: PageId, doc: DocumentId, event: CaptureEvent },
        /// Lo que el documento ve en `document.cookie`, y los segundos que vale como mucho (hasta que
        /// caduque la primera cookie; `u32::MAX`, sin tope). Vale mientras no llegue `CookiesChanged`.
        CookieReply = 23 { page: PageId, request: RequestId, cookies: String, fresh_for: u32 },
        /// Pudo cambiar lo que dijo algun `CookieReply`: una vez por cada lectura pedida.
        CookiesChanged = 36 {},
        StorageReply = 24 { page: PageId, request: RequestId, result: StorageResult },
        /// El `localStorage` de un area cambio, o se contesta una escritura de este proceso. `to`:
        /// sus documentos en este proceso (vacio si ya no queda ninguno).
        StorageChanged = 37 { to: Vec<(PageId, DocumentId)>, change: Box<StorageChange> },
        /// Recorrido del historial dentro del mismo documento (fragmentos, `pushState`). `index`:
        /// posicion de la entrada entre las del documento, empezando por la que lo cargo.
        /// `user`: lo pidio el usuario desde la interfaz; `cancelable`: la pagina puede
        /// cancelarlo (`HistoryTraverseCanceled`).
        RestoreSameDocument = 25 {
            page: PageId, doc: DocumentId, url: String, index: u32, history: Box<HistoryView>, user: bool, cancelable: bool,
        },
        /// Las entradas cambiaron sin recorrerlas (el documento vuelve de la cache de ida y vuelta).
        HistoryList = 75 { page: PageId, doc: DocumentId, history: Box<HistoryView> },
        /// El usuario deja `doc` desde la interfaz hacia la entrada `key` de su historial, que es
        /// de otro documento: `navigate` no cancelable antes de irse.
        TraversalLeaving = 76 { page: PageId, doc: DocumentId, key: String },
        SetColorScheme = 26 { scheme: ColorScheme },
        Ping = 27 { seq: u32 },
        Shutdown = 28 {},
        /// Preferencias del usuario que ven las paginas. `time_zone`: cambios de desplazamiento
        /// de su zona horaria, (instante UTC en ms desde 1970, minutos al este de UTC).
        /// `pdf_viewer`: el usuario abre los PDF en el navegador (`navigator.pdfViewerEnabled`).
        Environment = 29 { reduced_motion: bool, time_zone: Vec<(i64, i32)>, languages: Vec<String>, pdf_viewer: bool },
        /// Precede al `LoadDocument` de `doc`: si puede ejecutar scripts y, en ese caso, lo
        /// que necesitan con respuesta inmediata. `cookies` son las visibles para scripts;
        /// `local`, el `localStorage` de su origen; `visited`, los enlaces que este sitio ya
        /// llevo al usuario a seguir (nunca el historial general).
        ScriptContext = 30 {
            page: PageId, doc: DocumentId, enabled: bool, cookies_allowed: bool, cookies: String,
            local: Vec<(String, String)>,
            /// Su `sessionStorage` (en caja, como `history`).
            session: Box<SessionStorageView>,
            visited: Vec<String>, referrer: String, history_length: u32,
            /// Las entradas del historial que ve el documento.
            // En caja: este mensaje viaja dentro de enums que se mueven por valor.
            history: Box<HistoryView>,
            time_origin_ms: i64,
            /// Tiempos de la peticion del documento (Navigation Timing), contados desde
            /// `time_origin_ms`; opacos (todo a 0) si no hubo red o no se pueden saber.
            navigation: Box<ResourceTiming>,
            /// Como se llego al documento: 0 una navegacion, 1 una recarga, 2 por el historial.
            navigation_kind: u32,
            /// Redirecciones de su peticion (0 si alguna fue a otro origen).
            redirects: u32,
            /// Lo que el usuario ya decidio sobre los permisos que el documento puede ver (ver
            /// `decisions`); en un marco, solo los delegables, de la pestana.
            permissions: u32,
            /// `crossOriginIsolated` del documento (lo decide el navegador).
            cross_origin_isolated: bool,
            /// El usuario bloqueo las cookies y datos del sitio: acceder al almacenamiento falla
            /// como en Chrome (el navegador no sirve nada de todos modos).
            data_blocked: bool,
            /// Funciones que la politica de permisos le concede (`frame_features`).
            features: u32,
            /// Agente del documento: los documentos de una pestana con el mismo numero pueden
            /// compartir entorno JavaScript (mismo origen y aislamiento, en el mismo proceso). Lo
            /// decide solo el navegador; el renderer no tiene como proponerlo.
            agent: u64,
            /// Banderas `sandbox` del documento (atributo de su marco, lo heredado y la
            /// directiva de CSP de su respuesta), ya unidas por el navegador.
            sandbox: u32,
        },
        /// Hubo un refresco del monitor despues de un `FrameRequest`.
        FrameTick = 31 { page: PageId },
        /// Evento de un reproductor del documento `doc` (los numeros de reproductor se repiten en
        /// cada documento: el de uno anterior no debe llegar al del nuevo).
        MediaEvent = 32 { page: PageId, doc: DocumentId, player: PlayerId, event: MediaEvent },
        /// Formatos de medios que el sistema decodifica de verdad (ver `rsm_media::mime`).
        MediaFormats = 33 { formats: Vec<String> },
        /// Pantalla de la ventana de la pestana (`screen`), su area de trabajo y la ventana entera
        /// con la interfaz, en pixeles fisicos y coordenadas de pantalla. Va a todas las paginas de
        /// la pestana, marcos incluidos.
        Screen = 34 { page: PageId, screen: Rect, avail: Rect, window: Rect },
        /// Cache de ida y vuelta: la pagina deja de ejecutar tareas, temporizadores y red hasta
        /// `Thaw`, si su documento lo admite (responde con `Frozen`).
        Freeze = 48 { page: PageId },
        /// La pagina congelada vuelve a mostrarse (`pageshow` con `persisted`). `session`: su
        /// `sessionStorage` como esta ahora (lo escribieron las que vinieron despues).
        Thaw = 49 { page: PageId, session: Option<StorageItems> },
        /// El navegador va a dejar el documento (barra de direcciones, historial, recargar,
        /// cerrar): `beforeunload`, con un plazo, y responde con `BeforeUnloadReply`.
        BeforeUnload = 56 { page: PageId, request: u32 },
        /// Precede al `LoadDocument` de `doc` cuando la pagina es un marco: lo que el
        /// navegador decidio de el. `origin` es su origen serializado (`null` si es opaco) y
        /// `base`, la URL base de un documento `about:` (vacia en los demas). Con
        /// `cookies_blocked` sus cookies son de terceros y estan bloqueadas: `document.cookie`
        /// solo ve y escribe las particionadas (`Partitioned`) hasta que el documento obtenga
        /// acceso con `requestStorageAccess` (un `PermissionRequest` de `StorageAccess`, que
        /// decide el navegador). `tab` agrupa los documentos de una pestana que
        /// comparten proceso, para sus limites.
        /// `look`: lo que el elemento del marco dice de como se ve (`scrolling`, margenes).
        FrameContext = 60 { page: PageId, doc: DocumentId, tab: PageId, depth: u8, ancestors: Vec<String>, origin: String, base: String, name: String, cookies_blocked: bool, look: FrameLook },
        /// Pantalla completa del documento `doc`. `request` distinto de cero contesta a su
        /// peticion: concedida o negada (`on`), o hecha la salida. Cero: el navegador saca el
        /// documento de la pantalla completa (Esc, otra pestana, un dialogo...).
        Fullscreen = 65 { page: PageId, doc: DocumentId, request: u32, on: bool },
        /// El elemento del marco `frame` pasa a pantalla completa, o sale de ella: lo pide el
        /// documento del marco, y el navegador ya comprobo que puede.
        FrameFullscreen = 66 { page: PageId, doc: DocumentId, frame: u32, on: bool },
        /// Respuesta a `ToBrowser::PointerLock`; con `request` cero, el navegador suelta el puntero.
        PointerLock = 69 { page: PageId, doc: DocumentId, request: u32, result: PointerLockResult },
        /// La ventana flotante del video `player`; `width` y `height`, los de la ventana.
        PictureInPicture = 70 { page: PageId, doc: DocumentId, player: PlayerId, event: PipEvent, width: u32, height: u32 },
        /// Lo elegido en el menu contextual de un medio, para el marco que lo abrio.
        MediaMenu = 71 { page: PageId, action: MediaMenuAction },
        /// Lo pulsado en los controles de multimedia del sistema, para el marco que los lleva.
        MediaButton = 72 { page: PageId, button: MediaButton, position_ms: u64 },
        /// El marco `frame` del documento termino de cargar (bien o mal: no se dice cual).
        FrameLoaded = 61 { page: PageId, doc: DocumentId, frame: u32 },
        /// Lo pedido para el marco `frame` no cambio su documento (204, descarga o `stop()`): no se
        /// espera mas y el elemento no recibe `load`.
        FrameKept = 83 { page: PageId, doc: DocumentId, frame: u32 },
        /// `postMessage` de otra ventana. `origin` lo pone el navegador: es el del documento
        /// que lo envio de verdad.
        FrameMessage = 62 { page: PageId, doc: DocumentId, source: WindowRef, origin: String, data: Bytes, ports: Vec<(u64, u64)> },
        /// Lo que el documento tiene que saber de su ventana y de las que conoce.
        WindowState = 68 { page: PageId, doc: DocumentId, state: WindowState },
        /// Mensaje para el puerto `port` de este documento, enviado desde otra ventana.
        PortMessage = 63 { page: PageId, doc: DocumentId, port: u64, data: Bytes, ports: Vec<(u64, u64)> },
        /// Trozo de un `FrameMessage` o `PortMessage` grande, que llega despues sin datos. `first`
        /// empieza otro mensaje: lo que hubiera a medias se descarta.
        MessagePart = 73 { page: PageId, first: bool, data: Bytes },
        /// El navegador saco de su cola `bytes` bytes y `messages` mensajes de ventana o puerto de
        /// este renderer: puede mandar otros tantos (ver `limits::MESSAGE_WINDOW_BYTES`).
        MessageCredit = 74 { bytes: u64, messages: u32 },
        /// El documento que contiene a este marco dejo de mostrarlo (o volvio a hacerlo).
        FrameRendered = 64 { page: PageId, rendered: bool },
        /// Donde esta el foco de la pestana visto desde el documento `doc`. Lo decide el navegador;
        /// un documento nuevo da por hecho que lo tiene si es el de la pestana, y que no en un marco.
        FrameFocus = 77 { page: PageId, doc: DocumentId, at: FocusAt },
        /// Los marcos de las ventanas ajenas que el documento puede tocar: los nombres, en orden,
        /// de los de la ventana superior, de los de su padre (entre los que el ocupa
        /// `self_index`) y de los de cada marco suyo, por la clave de su elemento.
        FrameTree = 67 {
            page: PageId, doc: DocumentId, self_index: u32, top: Vec<String>, parent: Vec<String>, children: Vec<(u32, Vec<String>)>,
            /// Ventanas cuyo documento es del mismo agente que el de este (ver
            /// `ScriptContext::agent`), cada una con su pagina: la superior; la que lo contiene,
            /// con la clave que su documento dio a este marco; sus hermanos, por posicion entre los
            /// marcos del padre; los marcos suyos, por clave; y los marcos de estos, por la clave
            /// del hijo y la posicion.
            same_top: Option<PageId>, same_parent: Option<(PageId, u32)>,
            same_siblings: Vec<(u32, PageId)>, same_children: Vec<(u32, PageId)>,
            same_grandchildren: Vec<(u32, (u32, PageId))>,
        },
        /// Trozo de la corriente de respuestas de IndexedDB para el documento (`ctx` 0) o uno
        /// de sus workers.
        /// Respuesta del contexto WebGL `ctx` (formato de `rsm_webgl::gl::remote`); `ctx` 0 dice si
        /// hay WebGL (un byte, 1 o 0).
        Gl = 300 { ctx: u32, data: Bytes },
        /// La ventana de la pagina presenta por el proceso de GPU (`on`): sus lienzos WebGL opacos
        /// pueden dejar un hueco que el proceso de GPU rellena (`ToBrowser::VideoLayers`) en vez de
        /// leerse en cada fotograma. Sin ella, se leen y se pintan con la pagina.
        GlLayers = 301 { page: PageId, on: bool },
        Idb = 110 { page: PageId, doc: DocumentId, ctx: u32, data: Bytes },
        /// Trozo de la corriente de respuestas de Cache Storage (formato de `rsm_cache_wire`) para
        /// el documento (`ctx` 0) o uno de sus workers.
        Cache = 400 { page: PageId, doc: DocumentId, ctx: u32, data: Bytes },
        /// Trozo de la corriente de mensajes de los service workers (`rsm_sw::op`) para el documento
        /// (`ctx` 0) o el hilo de su service worker.
        ServiceWorker = 600 { page: PageId, doc: DocumentId, ctx: u32, data: Bytes },
        /// El documento (la pagina oculta de un service worker) arranca su hilo con el script `url`;
        /// `start` es el primer mensaje que recibe (`rsm_sw::op::START`).
        StartServiceWorker = 601 { page: PageId, doc: DocumentId, url: String, module: bool, start: Bytes },
        /// El documento (la pagina oculta de un `SharedWorker`) arranca su hilo con el script
        /// `url`, que descarga como el de cualquier worker. `source`: los bytes del de un `blob:`,
        /// que viven en quien lo creo (los grandes van antes en `MessagePart` y aqui van vacios).
        StartSharedWorker = 700 { page: PageId, doc: DocumentId, url: String, name: String, module: bool, credentials: Credentials, source: Option<Bytes> },
        /// Otro documento se conecta al `SharedWorker` de esta pagina oculta: su hilo recibe
        /// `connect` con el puerto `port` (`peer`, su par), que el navegador ya enruto.
        SharedWorkerConnect = 701 { page: PageId, doc: DocumentId, port: u64, peer: u64 },
        /// El objeto `SharedWorker` `id` del documento no se pudo conectar (o su script fallo):
        /// recibe `error`. `message`, para la consola.
        SharedWorkerError = 702 { page: PageId, doc: DocumentId, id: u32, message: String },
        /// El mensaje de service worker que viene detras, para el documento (`ctx` 0) o su hilo,
        /// trae los puertos `ports` (puerto, su otro extremo), que el navegador ya enruto.
        PortsArrive = 703 { page: PageId, doc: DocumentId, ctx: u32, ports: Vec<(u64, u64)> },
        /// Mensaje de un `BroadcastChannel` del mismo origen y particion para los canales
        /// `channels` del documento (`ctx` 0) o de uno de sus workers (structured clone).
        Broadcast = 410 { page: PageId, doc: DocumentId, ctx: u32, channels: Vec<u32>, data: Bytes },
        /// Novedad de una peticion de Web Locks del documento o de uno de sus workers.
        Locks = 411 { page: PageId, doc: DocumentId, ctx: u32, event: LockEvent },
        /// Respuesta a una peticion de `navigator.credentials` del documento.
        Credentials = 500 { page: PageId, doc: DocumentId, event: CredentialsEvent },
        /// Novedad de un dispositivo que pidio el documento.
        Device = 1200 { page: PageId, doc: DocumentId, event: DeviceEvent },
        /// Fin y tamanos del cuerpo del documento (Navigation Timing), antes de `DocumentEnd`.
        DocumentTiming = 412 { page: PageId, doc: DocumentId, body: BodyTiming },
        /// WebSocket `socket` de este documento: el apreton de manos termino. Estos mensajes
        /// llevan el documento para que el renderer ignore lo que llegue tras una navegacion.
        WsOpened = 100 { page: PageId, doc: DocumentId, socket: u32, protocol: String, extensions: String },
        WsMessage = 101 { page: PageId, doc: DocumentId, socket: u32, binary: bool, data: Bytes },
        /// Salieron `bytes` de los mensajes enviados (para `bufferedAmount`).
        WsSent = 102 { page: PageId, doc: DocumentId, socket: u32, bytes: u32 },
        /// La conexion fallo; va seguido de `WsClosed`.
        WsFailed = 103 { page: PageId, doc: DocumentId, socket: u32 },
        WsClosed = 104 { page: PageId, doc: DocumentId, socket: u32, code: u16, reason: String, clean: bool },
        /// Principio de un mensaje de mas de `limits::MAX_MESSAGE`, en orden; el resto llega en el
        /// `WsMessage` que lo sigue.
        WsPart = 105 { page: PageId, doc: DocumentId, socket: u32, data: Bytes },
        /// Rellena el formulario del campo `field` de `doc` con lo que eligio el usuario.
        AutofillFill = 90 { page: PageId, doc: DocumentId, field: u32, values: Vec<(FieldRole, String)> },
        /// Bloque 200-299: modo de prueba y diagnostico. Solo en el modo de prueba (`--prueba`):
        /// evalua `code` en el documento activo y escribe el resultado o la excepcion en su consola.
        TestEval = 200 { page: PageId, code: String },
        /// El navegador admite `bytes` mas del cuerpo de la subida `request` (ver
        /// `ToBrowser::UploadChunk`); 0: ya no la quiere.
        UploadCredit = 800 { page: PageId, request: RequestId, bytes: u32 },
        /// Van enviados `sent` bytes del cuerpo de la peticion `request` (se pidio con `progress`).
        UploadSent = 801 { page: PageId, doc: DocumentId, request: RequestId, sent: u64 },
        /// Lo elegido en el selector que pidio `FileChoose` (`None`: se cancelo o no se abrio). Con
        /// `more`, sigue en otro mensaje.
        FileChosen = 802 { page: PageId, doc: DocumentId, request: RequestId, files: Option<Vec<FileInfo>>, more: bool },
        /// Respuesta a `FileRead`; `None`: el archivo no se puede leer.
        FileData = 803 { page: PageId, doc: DocumentId, request: RequestId, data: Option<Bytes> },
    }
}

wire_enum! {
    // Los mismos rangos que `ToRenderer` (ver alli como se reservan).
    // rango 1..=47: nucleo (paginas, documentos, red, entrada, dialogos, medios)
    // rango 48..=59: cache de ida y vuelta
    // rango 60..=89: marcos y mensajes entre ventanas
    // rango 90..=99: autorrelleno y formularios
    // rango 100..=109: WebSocket
    // rango 110..=119: IndexedDB
    // rango 200..=299: modo de prueba y diagnostico
    // rango 300..=399: WebGL
    // rango 400..=499: Cache Storage (400..=409) y coordinacion entre pestanas, BroadcastChannel y
    // Web Locks (410..=419)
    // rango 500..=599: claves de acceso (WebAuthn)
    // rango 600..=609: service workers
    // rango 700..=799: SharedWorker
    // rango 800..=899: subidas y archivos
    // rango 900..=999: camara y microfono
    // rango 1200..=1299: dispositivos
    /// Del renderer al navegador. Todo se valida como hostil.
    pub enum ToBrowser {
        Hello = 1 { version: u16 },
        Pong = 2 { seq: u32 },
        /// El hilo de la pagina sigue vivo, parado en algo que tiene que darle el navegador (una
        /// fuente, los formatos de medios, la GPU): no cuenta como cuelgue.
        Waited = 36 {},
        /// Fotograma listo en `buffer`; `damage` vacio = todo.
        /// `doc` es el documento pintado.
        FrameReady = 3 { page: PageId, doc: DocumentId, surface: u32, buffer: u8, seq: u32, damage: Vec<Rect> },
        TitleChanged = 4 { page: PageId, doc: DocumentId, title: String },
        /// Icono RGBA no premultiplicado.
        FaviconChanged = 5 { page: PageId, doc: DocumentId, width: u32, height: u32, rgba: Bytes },
        CursorChanged = 6 { page: PageId, cursor: Cursor },
        HoverLink = 7 { page: PageId, doc: DocumentId, url: Option<String> },
        Navigate = 8 {
            page: PageId, doc: DocumentId, url: String, method: String, body: Option<Bytes>,
            content_type: Option<String>, disposition: Disposition, user_gesture: bool, replace: bool,
            /// La del documento o la del enlace o formulario que la pide, para `Referer`.
            referrer_policy: ReferrerPolicy,
            /// Envio de un formulario (lo rige `form-action`). Un renderer comprometido puede
            /// callarlo: es una segunda barrera; la primera la pone el renderer.
            form: bool,
            /// El cuerpo no va en `body`: numero de la subida y bytes en total, que llegan despues
            /// en `UploadChunk`. La peticion no se atiende hasta tenerlos.
            upload: Option<(RequestId, u64)>,
            /// Archivos elegidos que van dentro del cuerpo (ver [`FileSpan`]), en orden.
            files: Vec<FileSpan>,
        },
        Dialog = 9 { page: PageId, doc: DocumentId, dialog: u32, kind: DialogKind, message: String, default_text: String },
        ContextMenu = 10 { page: PageId, doc: DocumentId, info: ContextMenuInfo },
        LoadStateChanged = 11 { page: PageId, doc: DocumentId, state: LoadState, progress: f32 },
        FindResult = 12 { page: PageId, find_id: u32, matches: u32, active: u32, final_update: bool },
        GetCookies = 13 { page: PageId, doc: DocumentId, request: RequestId },
        SetCookie = 14 { page: PageId, doc: DocumentId, line: String },
        /// Lectura o escritura del `localStorage`. En una escritura, `request` la numera y el
        /// navegador la contesta siempre con un `StorageChanged` (0: sin respuesta).
        Storage = 15 { page: PageId, doc: DocumentId, request: RequestId, op: StorageOp },
        /// Desplazamiento del documento, para volver a el desde el historial o al restaurar la sesion.
        ScrollPosition = 38 { page: PageId, doc: DocumentId, x: f32, y: f32 },
        /// Lo que hay escrito sin enviar en los formularios del documento (ver [`FormState`]).
        FormState = 37 { page: PageId, doc: DocumentId, state: Box<FormState> },
        /// Escritura en el `sessionStorage` que guarda el navegador (solo si su `ScriptContext` lo
        /// traia), numerada y contestada como las de `Storage`.
        SessionStorage = 39 { page: PageId, doc: DocumentId, request: RequestId, op: StorageOp },
        Console = 16 { page: PageId, doc: DocumentId, level: ConsoleLevel, message: String, source: String, line: u32 },
        PermissionRequest = 17 { page: PageId, doc: DocumentId, request: RequestId, kind: PermissionKind },
        Fetch = 18 {
            page: PageId, doc: DocumentId, request: RequestId, url: String, method: String,
            headers: Vec<(String, String)>, body: Option<Bytes>, destination: Destination, mode: RequestMode,
            credentials: Credentials, cache: CacheMode, redirect: RedirectMode, referrer_policy: ReferrerPolicy,
            /// `sendBeacon` o `fetch` con `keepalive`: sigue aunque su documento se vaya antes de
            /// que termine. Si llega de un documento ya retirado, sale sin respuesta.
            keepalive: bool,
            /// Fuentes de `connect-src` (o `default-src`) de cada politica del documento, para
            /// comprobar cada redireccion. Solo restringen: el navegador las suma a las que conoce.
            csp_src: Vec<Vec<String>>,
            /// Worker de la pagina que la pide (0: el documento). Con un worker de red, el
            /// navegador aplica la CSP de la respuesta de su script principal (la que conoce); con
            /// uno que no conoce (`blob:`, `data:`), la del documento.
            worker: u32,
            /// El renderer avisa de lo que consume del cuerpo (`NetRead`): el navegador deja de
            /// leer de la red por encima de un tope de bytes sin consumir.
            paced: bool,
            priority: FetchPriority,
            /// Como en `Navigate`; el numero es `request`.
            upload: Option<(RequestId, u64)>,
            /// Alguien mira lo que se va enviando del cuerpo (`upload` de XHR): se le cuenta con
            /// `UploadSent`.
            progress: bool,
            /// Como en `Navigate`.
            files: Vec<FileSpan>,
        },
        CancelFetch = 19 { page: PageId, request: RequestId },
        /// Bytes del cuerpo de una peticion `paced` que la pagina ya consumio; `u32::MAX`: lo espera
        /// entero y ya no hay que frenarlo.
        NetRead = 74 { page: PageId, request: RequestId, bytes: u32 },
        FontRequest = 20 { file: u32 },
        /// Escribir en el portapapeles. Con `command_id` distinto de 0, la respuesta a un `Edit` de
        /// copiar o cortar (solo se acepta la de ese). Sin el, lo pide un script y hace falta una
        /// pulsacion reciente del usuario: con `request` distinto de 0 es `navigator.clipboard` (se
        /// contesta con `ClipboardReply`); con 0, `execCommand` o un evento `copy`.
        ClipboardWrite = 21 { page: PageId, doc: DocumentId, command_id: u32, request: u32, data: ClipboardData },
        /// Trozo de los pixeles de la imagen del siguiente `ClipboardWrite`.
        ClipboardPixels = 420 { page: PageId, data: Bytes },
        /// `navigator.clipboard.read` (`image`) y `readText`. El navegador decide, pregunta al usuario
        /// si hace falta y contesta con `ClipboardReply`.
        ClipboardRead = 421 { page: PageId, doc: DocumentId, request: u32, image: bool },
        /// Cambio de la entrada actual sin cambiar de documento. `key` e `id` vacios: los pone
        /// el navegador.
        SameDocumentNavigation = 22 {
            page: PageId, doc: DocumentId, url: String, replace: bool, key: String, id: String, state: Bytes, history_state: Bytes,
        },
        /// `navigation.traverseTo`, `back` y `forward`.
        HistoryTraverse = 80 { page: PageId, doc: DocumentId, key: String },
        /// La pagina cancelo el recorrido que se le pidio.
        HistoryTraverseCanceled = 76 { page: PageId, doc: DocumentId, key: String },
        /// `window.stop()`: cancela la navegacion a otro documento que hubiera pedido y lo que
        /// cargaban sus marcos; con `frame` (distinto de 0), solo la carga de ese marco.
        HistoryStop = 81 { page: PageId, doc: DocumentId, frame: u32 },
        /// Estado de la Navigation API de la navegacion entre documentos que pide a continuacion.
        HistoryNavigationState = 77 { page: PageId, doc: DocumentId, state: Bytes },
        TextInputState = 23 { page: PageId, editable: bool, caret: Rect },
        /// `history.go(delta)`.
        HistoryGo = 24 { page: PageId, doc: DocumentId, delta: i32 },
        /// El usuario pulso «Descargar» en el visor de PDF: el navegador descarga la URL del
        /// documento `doc`, que ya conoce. Solo cuenta tras una entrada real del usuario.
        SaveDocument = 34 { page: PageId, doc: DocumentId },
        /// `location.reload()`.
        Reload = 25 { page: PageId, doc: DocumentId },
        /// Pide un `FrameTick` tras el proximo refresco del monitor.
        FrameRequest = 26 { page: PageId },
        /// Abre un reproductor para `url`. `mime`: tipo declarado por la pagina, si lo hay.
        /// `csp_src`: listas de `media-src` que cada redireccion tiene que cumplir (como en `Fetch`).
        MediaOpen = 27 { page: PageId, doc: DocumentId, player: PlayerId, url: String, cors: MediaCors, mime: String, csp_src: Vec<Vec<String>> },
        MediaCommand = 28 { page: PageId, player: PlayerId, command: MediaCommand },
        MediaClose = 29 { page: PageId, player: PlayerId },
        /// `requestFullscreen` (`on`) o la salida del ultimo elemento a pantalla completa del
        /// documento. `request` es un numero del documento, distinto de cero, que la respuesta
        /// (`ToRenderer::Fullscreen`) repite.
        Fullscreen = 30 { page: PageId, doc: DocumentId, request: u32, on: bool },
        /// Sobre el elemento del marco `frame`: con `on`, ya esta a pantalla completa y pintado
        /// (respuesta a `ToRenderer::FrameFullscreen`); sin el, este documento lo saco.
        FrameFullscreen = 68 { page: PageId, doc: DocumentId, frame: u32, on: bool },
        /// `requestPointerLock` (`on`; `unadjusted`: sin la aceleracion del sistema) o
        /// `exitPointerLock`. `request` es un numero del documento, distinto de cero.
        PointerLock = 71 { page: PageId, doc: DocumentId, request: u32, on: bool, unadjusted: bool },
        /// Ctrl+rueda que la pagina no ha cancelado (`InputEvent::Wheel` con `ctrl`, a saltos):
        /// el navegador da un paso de zoom, como mucho uno por cada rueda que mando.
        ZoomWheel = 75 { page: PageId, zoom_in: bool },
        /// `requestPictureInPicture` y lo que sigue, para el reproductor `player`; `width` y
        /// `height`, el tamano natural del video.
        PictureInPicture = 70 { page: PageId, doc: DocumentId, player: PlayerId, ask: PipAsk, width: u32, height: u32 },
        /// Cambio lo que suena en el documento; `None`, ya nada.
        MediaPanel = 72 { page: PageId, doc: DocumentId, panel: Option<MediaPanelInfo> },
        /// La `Content-Security-Policy` de un `<meta>` del documento, para lo que decide el navegador
        /// (que entra en sus marcos y que heredan los que no vienen de la red). Solo restringe.
        MetaPolicy = 82 { page: PageId, doc: DocumentId, policy: String },
        /// El `sandbox` del elemento del marco `frame` cambio sin pedir otro documento: rige desde
        /// la siguiente carga del marco, no en el documento que tiene.
        FrameSandbox = 83 { page: PageId, doc: DocumentId, frame: u32, sandbox: u32 },
        /// Carga `url` (o `srcdoc`) en el marco `frame` del documento, creandolo si no existia.
        FrameNavigate = 60 {
            page: PageId, doc: DocumentId, frame: u32, url: String, srcdoc: Option<String>, name: String,
            sandbox: u32, referrer_policy: ReferrerPolicy, replace: bool, look: FrameLook,
        allow: String,
        allowfullscreen: bool,
        },
        /// El elemento del marco salio del documento.
        FrameDetach = 61 { page: PageId, doc: DocumentId, frame: u32 },
        /// Donde quedan los marcos del documento en el fotograma que sigue.
        FramePlacements = 62 { page: PageId, frames: Vec<FramePlacement> },
        /// `postMessage` a otra ventana del arbol. `target_origin` es `*` o un origen. `ports`:
        /// puertos que lleva (identificador y el de su otro extremo, en este documento); el
        /// navegador los sustituye por los que valen en el destino.
        PostMessage = 63 { page: PageId, doc: DocumentId, target: WindowRef, target_origin: String, data: Bytes, ports: Vec<(u64, u64)> },
        /// Navegacion de otra ventana: `window` (por referencia) o, si falta, la que se llame
        /// `name` (`_parent`, `_top` o el nombre de un marco). `form`: es el envio de un
        /// formulario, y el navegador aplica `form-action` (ver `Navigate`).
        NavigateFrame = 64 {
            page: PageId, doc: DocumentId, window: Option<WindowRef>, name: String, url: String, method: String,
            body: Option<Bytes>, content_type: Option<String>, user_gesture: bool, replace: bool, form: bool,
            /// La ventana nueva que abra tiene `opener`.
            opener: bool,
            referrer_policy: ReferrerPolicy,
            /// Como en `Navigate`.
            upload: Option<(RequestId, u64)>,
            files: Vec<FileSpan>,
        },
        /// Mensaje para un puerto que este documento entrego a otra ventana (o cuyo par recibio).
        PortMessage = 65 { page: PageId, doc: DocumentId, port: u64, data: Bytes, ports: Vec<(u64, u64)> },
        /// Trozo de un `PostMessage` o `PortMessage` de mas de `limits::MAX_MESSAGE`, que llega
        /// despues sin datos. Como `ToRenderer::MessagePart`.
        MessagePart = 73 { page: PageId, doc: DocumentId, first: bool, data: Bytes },
        /// El `PostMessage`, `PortMessage` o envio de `BroadcastChannel` que sigue, sin datos ni
        /// puertos, aun espera sitio en la ventana: el navegador decide ya a quien va, y sus datos
        /// llegan despues en `MessageBody`, aunque entretanto su documento se haya ido.
        BodyLater = 78 {},
        /// Los datos del anuncio (`BodyLater`) mas antiguo que no los tiene; los grandes van antes
        /// en `MessagePart` y aqui van vacios.
        MessageBody = 79 { page: PageId, doc: DocumentId, data: Bytes },
        /// Nadie queda en este documento al otro lado del puerto `port`.
        PortClose = 66 { page: PageId, doc: DocumentId, port: u64 },
        /// `window.open`, `close`, `focus` y `opener = null`.
        Window = 69 { page: PageId, doc: DocumentId, op: WindowOp },
        /// Trozo de un cuerpo que no cabia en su peticion, en orden (`offset` bytes van por
        /// delante) y sin pasar de lo admitido con `UploadCredit`.
        UploadChunk = 800 { page: PageId, request: RequestId, offset: u64, data: Bytes },
        /// Un campo de archivo pide el selector. Hace falta una pulsacion reciente, que se gasta.
        /// Contesta `FileChosen`.
        FileChoose = 802 { page: PageId, doc: DocumentId, request: RequestId, multiple: bool, directory: bool, accept: String },
        /// Lee `len` bytes desde `offset` del archivo del permiso `file`. Contesta `FileData`.
        FileRead = 803 { page: PageId, doc: DocumentId, request: RequestId, file: u64, offset: u64, len: u32 },
        /// El elemento del marco tiene caja en la pagina, o dejo de tenerla (`display: none`).
        FrameRendered = 67 { page: PageId, doc: DocumentId, frame: u32, rendered: bool },
        /// Videos y lienzos WebGL de la superficie `surface` a partir de su proximo `FrameReady`.
        VideoLayers = 31 { page: PageId, surface: u32, videos: Vec<VideoRect>, gl: Vec<GlRect> },
        /// Trozo de la corriente de peticiones de IndexedDB del documento (`ctx` 0) o de uno de
        /// sus workers. El navegador la reensambla y valida cada elemento.
        /// Mensaje para el contexto WebGL `ctx` del documento (numero que elige el renderer); `ctx` 0
        /// sin datos pregunta si hay WebGL. Espera siempre un `Gl` de vuelta.
        Gl = 300 { page: PageId, doc: DocumentId, ctx: u32, data: Bytes },
        Idb = 110 { page: PageId, doc: DocumentId, ctx: u32, data: Bytes },
        /// Trozo de la corriente de peticiones de Cache Storage (formato de `rsm_cache_wire`) del
        /// documento (`ctx` 0) o de uno de sus workers. El navegador la reensambla y valida cada
        /// elemento; la particion la pone el.
        Cache = 400 { page: PageId, doc: DocumentId, ctx: u32, data: Bytes },
        /// `BroadcastChannel` del documento (`ctx` 0) o de uno de sus workers. El navegador
        /// lo reparte entre los del mismo origen y particion (la de `localStorage`).
        Broadcast = 410 { page: PageId, doc: DocumentId, ctx: u32, op: BroadcastOp },
        /// Web Locks del documento o de uno de sus workers, con el mismo ambito.
        Locks = 411 { page: PageId, doc: DocumentId, ctx: u32, op: LockOp },
        /// `navigator.credentials` de un documento (claves de acceso).
        Credentials = 500 { page: PageId, doc: DocumentId, op: CredentialsOp },
        /// `navigator.mediaDevices` de un documento.
        Capture = 900 { page: PageId, doc: DocumentId, op: CaptureOp },
        /// Lo que el documento pide a un dispositivo del equipo (`navigator.geolocation`).
        Device = 1200 { page: PageId, doc: DocumentId, op: DeviceOp },
        /// Termino el worker `ctx` (nunca 0) del documento: se van sus canales, locks y peticiones.
        CoordGone = 412 { page: PageId, doc: DocumentId, ctx: u32 },
        /// Trozo de la corriente de mensajes de los service workers (`rsm_sw::op`) del documento
        /// (`ctx` 0) o del hilo de su service worker.
        ServiceWorker = 600 { page: PageId, doc: DocumentId, ctx: u32, data: Bytes },
        /// `new SharedWorker(url, { name, type, credentials })` del documento. `id`, el numero
        /// del objeto en su documento; `port`, el puerto que se entrega al worker (su par `peer`
        /// se queda en el documento); `csp_src`, las listas de `worker-src` de sus `<meta>`. La
        /// clave (origen, particion, incognito) la pone el navegador. `source`: los bytes de un
        /// `blob:` (como en `StartSharedWorker`); solo cuentan si el worker aun no existe.
        SharedWorker = 700 {
            page: PageId,
            doc: DocumentId,
            id: u32,
            url: String,
            name: String,
            module: bool,
            credentials: Credentials,
            port: u64,
            peer: u64,
            csp_src: Vec<Vec<String>>,
            source: Option<Bytes>,
        },
        /// De la pagina oculta de un `SharedWorker`: su hilo termino (`close()`) o su script no
        /// se pudo cargar (`failed`).
        SharedWorkerClosed = 701 { page: PageId, doc: DocumentId, failed: bool },
        /// Abre el WebSocket `socket` (numero que elige el renderer, unico en la pagina). La
        /// conexion la hace el navegador, que comprueba origen, contenido mixto y red local.
        WsOpen = 100 { page: PageId, doc: DocumentId, socket: u32, worker: u32, url: String, protocols: Vec<String> },
        WsSend = 101 { page: PageId, doc: DocumentId, socket: u32, binary: bool, data: Bytes },
        /// Empieza el cierre ordenado. `code`: `None`, 1000 o 3000..=4999.
        WsClose = 102 { page: PageId, doc: DocumentId, socket: u32, code: Option<u16>, reason: String },
        /// Corta la conexion sin cerrar el protocolo (la pagina se va o la dio por fallida).
        WsAbort = 103 { page: PageId, doc: DocumentId, socket: u32 },
        /// El documento pide preparar la conexion con el origen de `url` (`<link rel=preconnect>`),
        /// o solo resolver su nombre (`dns_only`). El navegador pone sus reglas y su tope.
        Preconnect = 45 { page: PageId, doc: DocumentId, url: String, dns_only: bool, anonymous: bool },
        /// Respuesta a `Freeze`: `ok` si el documento quedo congelado; si no, sigue como estaba.
        Frozen = 48 { page: PageId, doc: DocumentId, ok: bool },
        /// Respuesta a `BeforeUnload`: `wants` si un oyente pidio confirmar la salida. Decide el
        /// navegador (solo cuenta con activacion del usuario).
        BeforeUnloadReply = 56 { page: PageId, doc: DocumentId, request: u32, wants: bool },
        /// El documento tiene (o dejo de tener) oyentes de `beforeunload`: sin ellos el navegador
        /// no pregunta antes de dejarlo.
        BeforeUnloadListeners = 57 { page: PageId, doc: DocumentId, any: bool },
        /// El foco paso a un campo rellenable (o salio, con `None`).
        AutofillFocus = 90 { page: PageId, doc: DocumentId, field: Option<AutofillField> },
        /// Se va a enviar un formulario con contrasena.
        FormSubmitted = 91 { page: PageId, doc: DocumentId, form: SubmittedForm },
        /// Abre un reproductor alimentado por un `MediaSource` de la pagina (sin red).
        MediaOpenMse = 32 { page: PageId, doc: DocumentId, player: PlayerId },
        /// Datos y cambios del `MediaSource` de un reproductor abierto con `MediaOpenMse`.
        MediaMse = 33 { page: PageId, player: PlayerId, op: MseOp },
        /// Salida de un `AudioContext` de la pagina, como un reproductor mas (`player`, del mismo
        /// espacio de numeros que `MediaOpen`): el navegador responde con `MediaEvent::Control` y
        /// `MediaEvent::AudioRing`, y la mezcla con los demas. Suena con `MediaCommand::Play`, se
        /// para con `Pause` y se cierra con `MediaClose`. `sample_rate`: el de las muestras.
        AudioOpen = 35 { page: PageId, doc: DocumentId, player: PlayerId, sample_rate: u32 },
    }
}

fn check(ok: bool, what: &'static str) -> Result<(), DecodeError> {
    if ok { Ok(()) } else { Err(DecodeError::BadValue(what)) }
}

fn max_len(s: &str, max: usize, what: &'static str) -> Result<(), DecodeError> {
    if s.len() > max { Err(DecodeError::TooLong(what)) } else { Ok(()) }
}

fn no_controls(s: &str, what: &'static str) -> Result<(), DecodeError> {
    check(!s.chars().any(|c| c.is_control()), what)
}

fn check_url(s: &str) -> Result<(), DecodeError> {
    max_len(s, limits::MAX_URL, "url")?;
    check(!s.is_empty(), "url vacia")
}

/// El cuerpo de una peticion: dentro de ella, o anunciado para llegar detras, nunca las dos cosas.
fn check_upload(body: &Option<Bytes>, upload: &Option<(RequestId, u64)>) -> Result<(), DecodeError> {
    check(body.as_ref().is_none_or(|b| b.0.len() <= limits::MAX_INLINE_BODY), "cuerpo")?;
    check(upload.is_none_or(|u| body.is_none() && (1..=limits::MAX_UPLOAD_BODY).contains(&u.1)), "subida")
}

/// Los archivos que van dentro de un cuerpo: en orden, dentro de lo que manda el renderer y sin
/// pasar entre todo del cuerpo mas grande.
fn check_spans(body: &Option<Bytes>, upload: &Option<(RequestId, u64)>, files: &[FileSpan]) -> Result<(), DecodeError> {
    let raw = body.as_ref().map_or_else(|| upload.map_or(0, |u| u.1), |b| b.0.len() as u64);
    check(files.len() <= limits::MAX_CHOSEN_FILES, "archivos")?;
    let mut last = 0;
    for f in files {
        check(f.len > 0 && f.at >= last && f.at <= raw && f.offset.checked_add(f.len).is_some(), "archivos")?;
        last = f.at;
    }
    Ok(())
}

/// Lo que se dice de un archivo elegido.
fn check_file(f: &FileInfo) -> Result<(), DecodeError> {
    max_len(&f.name, limits::MAX_FILE_NAME, "nombre de archivo")?;
    max_len(&f.relative, limits::MAX_FILE_NAME, "ruta de archivo")?;
    max_len(&f.mime, 128, "tipo de archivo")
}

/// Listas de la CSP de una peticion, dentro de los topes.
fn check_csp(lists: &[Vec<String>]) -> Result<(), DecodeError> {
    check(lists.len() <= limits::MAX_CSP_LISTS, "politicas")?;
    for l in lists {
        check(l.len() <= limits::MAX_CSP_SOURCES && l.iter().all(|s| !s.is_empty() && s.len() <= limits::MAX_CSP_SOURCE), "fuentes de la CSP")?;
    }
    Ok(())
}

fn check_size(width: u32, height: u32, scale: f32) -> Result<(), DecodeError> {
    check(width <= MAX_SIDE && height <= MAX_SIDE, "tamano")?;
    check((limits::MIN_SCALE..=limits::MAX_SCALE).contains(&scale), "escala")
}

fn check_zoom(z: f32) -> Result<(), DecodeError> {
    check((limits::MIN_ZOOM..=limits::MAX_ZOOM).contains(&z), "zoom")
}

fn check_headers(h: &[(String, String)]) -> Result<(), DecodeError> {
    check(h.len() <= limits::MAX_HEADERS, "demasiadas cabeceras")?;
    for (n, v) in h {
        max_len(n, limits::MAX_HEADER_NAME, "nombre de cabecera")?;
        max_len(v, limits::MAX_HEADER_VALUE, "valor de cabecera")?;
    }
    Ok(())
}

fn check_head(h: &ResponseHead) -> Result<(), DecodeError> {
    // Las respuestas opacas no llevan URL.
    max_len(&h.url, limits::MAX_URL, "url")?;
    check(!h.url.is_empty() || matches!(h.kind, ResponseKind::Opaque | ResponseKind::OpaqueRedirect), "url vacia")?;
    max_len(&h.status_text, 1024, "texto de estado")?;
    max_len(&h.content_type, 1024, "tipo")?;
    check_headers(&h.headers)
}

fn check_timing(t: &ResourceTiming) -> Result<(), DecodeError> {
    check(t.marks.len() == limits::TIMING_MARKS, "marcas de tiempo")?;
    check(t.marks.iter().all(|m| *m <= limits::MAX_TIMING), "tiempo")?;
    // Opaca: todo a 0. Si no, de fetchStart a responseStart sin retroceder.
    let told = [&t.next_hop_protocol, &t.content_type, &t.content_encoding, &t.server_timing].iter().any(|s| !s.is_empty());
    check(t.timing_allow_passed || (t.marks.iter().all(|m| *m == 0) && !told && !t.from_cache), "tiempos opacos")?;
    max_len(&t.content_type, limits::MAX_BODY_TYPE, "tipo del cuerpo")?;
    max_len(&t.content_encoding, limits::MAX_BODY_CODING, "codificacion del cuerpo")?;
    max_len(&t.server_timing, limits::MAX_SERVER_TIMING, "Server-Timing")?;
    let seq = [2, 3, 4, 5, 6, 8, 10].map(|i| t.marks[i]);
    check(seq.windows(2).all(|w| w[0] <= w[1]), "orden de los tiempos")?;
    max_len(&t.next_hop_protocol, 16, "protocolo")
}

impl InputEvent {
    /// Deja el texto y el cursor de una composicion como los admite el renderer: el sistema puede dar
    /// uno mas largo, o un cursor en medio de un caracter.
    pub fn fit(&mut self) {
        let cut = |text: &mut String| text.truncate(text.floor_char_boundary(limits::MAX_INPUT_TEXT));
        match self {
            InputEvent::Text { text } | InputEvent::ImeCommit { text } => cut(text),
            InputEvent::ImePreedit { text, cursor } => {
                cut(text);
                *cursor = cursor.map(|c| text.floor_char_boundary(c as usize) as u32);
            }
            _ => {}
        }
    }
}

fn check_input(e: &InputEvent) -> Result<(), DecodeError> {
    match e {
        InputEvent::Text { text } | InputEvent::ImeCommit { text } => max_len(text, limits::MAX_INPUT_TEXT, "texto"),
        InputEvent::ImePreedit { text, cursor } => {
            max_len(text, limits::MAX_INPUT_TEXT, "composicion")?;
            check(cursor.is_none_or(|c| (c as usize) <= text.len() && text.is_char_boundary(c as usize)), "cursor IME")
        }
        InputEvent::Wheel { dx, dy, .. } => check(dx.abs() <= 1e4 && dy.abs() <= 1e4, "rueda"),
        InputEvent::MouseMove { buttons, .. } => check(*buttons < 8, "botones"),
        InputEvent::MouseMotion { dx, dy, buttons, .. } => check(dx.unsigned_abs() <= 100_000 && dy.unsigned_abs() <= 100_000 && *buttons < 8, "movimiento"),
        _ => Ok(()),
    }
}

impl ToRenderer {
    /// Codigo de salida del renderer que no puede leer `data`: dice de que mensaje se trataba sin
    /// nada de su contenido.
    pub fn unreadable_exit(data: &[u8]) -> u32 {
        let mut r = Reader::new(data);
        let tag = r.u16().and_then(|_| r.u16()).unwrap_or(0);
        EXIT_UNREADABLE | u32::from(tag)
    }

    /// Si `code` es el de [`unreadable_exit`](Self::unreadable_exit), la clase del mensaje.
    pub fn unreadable_kind(code: u32) -> Option<&'static str> {
        let tag = u16::try_from(code.checked_sub(EXIT_UNREADABLE)?).ok()?;
        Some(ToRenderer::name_of(tag).unwrap_or("desconocido"))
    }

    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u16(PROTOCOL_VERSION);
        self.put(&mut w);
        w.buf
    }

    /// Decodifica y valida. Cualquier fallo invalida el mensaje.
    pub fn decode(data: &[u8]) -> Result<ToRenderer, DecodeError> {
        let mut r = Reader::new(data);
        let v = r.u16()?;
        if v != PROTOCOL_VERSION {
            return Err(DecodeError::Version(v));
        }
        let m = ToRenderer::get(&mut r)?;
        r.finish()?;
        m.validate()?;
        Ok(m)
    }

    pub fn validate(&self) -> Result<(), DecodeError> {
        use ToRenderer::*;
        match self {
            Init { locale, font_files, .. } => {
                max_len(locale, 64, "idioma")?;
                check(*font_files <= limits::MAX_FONT_FILES, "archivos de fuentes")
            }
            CreatePage { width, height, scale, zoom, .. } => {
                check_size(*width, *height, *scale)?;
                check_zoom(*zoom)
            }
            Surface { width, height, .. } => check(SurfaceLayout::new(*width, *height).is_some(), "superficie"),
            NetBlocked { blocked, .. } => max_len(blocked, limits::MAX_ORIGIN, "origen negado"),
            SurfaceAck { buffer, .. } => check(*buffer < SurfaceLayout::BUFFERS, "buffer"),
            FileChosen { files: Some(files), .. } => {
                check(files.len() <= limits::MAX_CHOSEN_BATCH, "archivos")?;
                files.iter().try_for_each(check_file)
            }
            FileData { data: Some(data), .. } => check(data.0.len() <= limits::MAX_DATA_CHUNK, "datos de archivo"),
            LoadDocument { response, .. } => check_head(response),
            NetResponse { head, timing, .. } => {
                check_head(head)?;
                check_timing(timing)
            }
            NetEnd { body: Some(b), .. } => check(b.response_end <= limits::MAX_TIMING, "fin"),
            DocumentData { data, .. } | NetData { data, .. } => check(data.0.len() <= limits::MAX_DATA_CHUNK, "trozo"),
            Input { event, .. } => check_input(event),
            Resize { width, height, scale, .. } => check_size(*width, *height, *scale),
            Screen { screen, avail, window, .. } => check(screen.is_sane() && avail.is_sane() && window.is_sane(), "pantalla"),
            Find { text, .. } => max_len(text, limits::MAX_FIND_TEXT, "busqueda"),
            TestEval { code, .. } => max_len(code, limits::MAX_TEST_CODE, "codigo de prueba"),
            Zoom { factor, .. } => check_zoom(*factor),
            Edit { data, .. } => check(data.is_valid(), "pegar"),
            ClipboardPixels { data, .. } => check(data.0.len() <= limits::MAX_CLIPBOARD_CHUNK, "portapapeles"),
            ClipboardReply { data, .. } => check(data.is_valid(), "portapapeles"),
            DialogReply { text, .. } => text.as_ref().map_or(Ok(()), |t| max_len(t, limits::MAX_DIALOG_TEXT, "respuesta")),
            CookieReply { cookies, .. } => max_len(cookies, limits::MAX_COOKIE_STRING, "cookies"),
            StorageChanged { change, .. } => {
                for text in [&change.key, &change.old, &change.new].into_iter().flatten() {
                    max_len(text, limits::MAX_STORAGE_ITEM, "almacenamiento")?;
                }
                max_len(&change.url, limits::MAX_URL, "url")
            }
            RestoreSameDocument { url, history, .. } => {
                check(history.is_valid(), "historial")?;
                check_url(url)
            }
            HistoryList { history, .. } => check(history.is_valid(), "historial"),
            TraversalLeaving { key, .. } => max_len(key, limits::MAX_HISTORY_KEY, "clave de historial"),
            Environment { time_zone, languages, .. } => {
                check(time_zone.len() <= limits::MAX_TIME_CHANGES && time_zone.iter().all(|c| c.1.abs() <= 24 * 60), "zona horaria")?;
                check(languages.len() <= 32 && languages.iter().all(|l| l.len() <= 64), "idiomas")
            }
            ScriptContext {
                cookies,
                local,
                session,
                visited,
                referrer,
                history_length,
                history,
                navigation,
                navigation_kind,
                redirects,
                features,
                sandbox,
                permissions,
                ..
            } => {
                max_len(&session.partition, limits::MAX_URL, "particion")?;
                let session = session.items.iter().map(|i| i.0.len() + i.1.len()).sum::<usize>();
                check(session <= limits::MAX_STORAGE_ITEM, "almacenamiento de sesion")?;
                check(history.is_valid(), "historial")?;
                check_timing(navigation)?;
                check(*navigation_kind <= 2 && *redirects <= limits::MAX_REDIRECTS, "navegacion")?;
                max_len(cookies, limits::MAX_COOKIE_STRING, "cookies")?;
                max_len(referrer, limits::MAX_URL, "referrer")?;
                check(local.iter().map(|i| i.0.len() + i.1.len()).sum::<usize>() <= limits::MAX_STORAGE_ITEM, "almacenamiento")?;
                check(visited.iter().all(|u| u.len() <= limits::MAX_VISITED_URL), "visitados")?;
                check(features & !crate::frame_features::ALL == 0 && *sandbox <= crate::sandbox::ALL, "permisos del documento")?;
                check(permissions & !crate::decisions::ALL == 0, "decisiones de permisos")?;
                check(*history_length >= 1, "historial")
            }
            Thaw { session, .. } => {
                let bytes = session.iter().flatten().map(|i| i.0.len() + i.1.len()).sum::<usize>();
                check(bytes <= limits::MAX_STORAGE_ITEM, "almacenamiento de sesion")
            }
            MediaEvent { event, .. } => check(event.is_valid(), "evento de medios"),
            MediaFormats { formats } => check(formats.len() <= 64 && formats.iter().all(|f| f.len() <= 64), "formatos de medios"),
            FrameContext { origin, ancestors, base, name, depth, look, .. } => {
                max_len(origin, limits::MAX_ORIGIN, "origen")?;
                let fits = |o: &String| o.len() <= limits::MAX_ORIGIN;
                check(ancestors.len() <= limits::MAX_FRAME_DEPTH as usize + 1 && ancestors.iter().all(fits), "antepasados del marco")?;
                max_len(base, limits::MAX_URL, "url base")?;
                max_len(name, limits::MAX_WINDOW_NAME, "nombre de marco")?;
                check(u32::from(*depth) <= limits::MAX_FRAME_DEPTH && look.is_valid(), "marco")
            }
            FrameTree { top, parent, children, same_siblings, same_children, same_grandchildren, .. } => {
                let ok = |n: &[String]| n.len() <= limits::MAX_FRAMES_PER_DOCUMENT && n.iter().all(|s| s.len() <= limits::MAX_FRAME_NAME);
                check(
                    ok(top)
                        && ok(parent)
                        && children.len() <= limits::MAX_FRAMES_PER_DOCUMENT
                        && children.iter().all(|c| ok(&c.1))
                        && same_siblings.len() <= parent.len()
                        && same_children.len() <= children.len()
                        && same_grandchildren.len() <= limits::MAX_FRAMES_PER_DOCUMENT,
                    "arbol de marcos",
                )
            }
            WindowState { state, .. } => check(
                match state {
                    crate::types::WindowState::Context { name, .. } => name.len() <= limits::MAX_FRAME_NAME,
                    crate::types::WindowState::Closed { window } => window.is_valid(),
                    crate::types::WindowState::Location { window, url } => window.is_valid() && url.len() <= limits::MAX_URL,
                },
                "ventana",
            ),
            FrameMessage { origin, data, ports, source, .. } => {
                check(source.is_valid(), "ventana")?;
                max_len(origin, limits::MAX_ORIGIN, "origen")?;
                check(data.0.len() <= limits::MAX_MESSAGE && ports.len() <= limits::MAX_MESSAGE_PORTS, "mensaje")
            }
            PortMessage { data, ports, .. } => check(data.0.len() <= limits::MAX_MESSAGE && ports.len() <= limits::MAX_MESSAGE_PORTS, "mensaje"),
            MessagePart { data, .. } => check(data.0.len() <= limits::MAX_MESSAGE && !data.0.is_empty(), "trozo de mensaje"),
            Gl { data, .. } => check(data.0.len() <= limits::MAX_GL_MESSAGE, "webgl"),
            Idb { data, .. } => check(data.0.len() <= limits::MAX_IDB_CHUNK && !data.0.is_empty(), "indexeddb"),
            Broadcast { channels, data, .. } => {
                check(!channels.is_empty() && channels.len() <= limits::MAX_CLIENT_CHANNELS && data.0.len() <= limits::MAX_MESSAGE, "BroadcastChannel")
            }
            Locks { event, .. } => check(event.is_valid(), "Web Locks"),
            Credentials { event, .. } => check(event.is_valid(), "claves de acceso"),
            PermissionStates { permissions, .. } => check(permissions & !crate::decisions::ALL == 0, "decisiones de permisos"),
            Capture { event: CaptureEvent::Devices { devices, .. }, .. } => {
                check(devices.len() <= MAX_DEVICES && devices.iter().all(|d| d.is_valid()), "dispositivos")
            }
            Capture { event: CaptureEvent::Opened { device, len, .. }, .. } => check(device.is_valid() && *len <= crate::captureproc::MAX_RING, "captura"),
            Cache { data, .. } => check(data.0.len() <= limits::MAX_CACHE_CHUNK && !data.0.is_empty(), "cache storage"),
            ServiceWorker { data, .. } => check(data.0.len() <= limits::MAX_SW_CHUNK && !data.0.is_empty(), "service worker"),
            PortsArrive { ports, .. } => check(!ports.is_empty() && ports.len() <= limits::MAX_MESSAGE_PORTS, "puertos"),
            StartSharedWorker { url, name, source, .. } => {
                check_url(url)?;
                check(source.as_ref().is_none_or(|s| s.0.len() <= limits::MAX_MESSAGE), "script de un SharedWorker")?;
                max_len(name, limits::MAX_WORKER_NAME, "nombre de worker")
            }
            SharedWorkerError { message, .. } => max_len(message, limits::MAX_CONSOLE_TEXT, "consola"),
            StartServiceWorker { url, start, .. } => {
                max_len(url, limits::MAX_URL, "url")?;
                check(start.0.len() <= limits::MAX_SW_CHUNK && !start.0.is_empty(), "service worker")
            }
            WsOpened { protocol, extensions, .. } => {
                max_len(protocol, 1024, "subprotocolo")?;
                max_len(extensions, 1024, "extensiones")
            }
            WsMessage { data, .. } | WsPart { data, .. } => check(data.0.len() <= limits::MAX_MESSAGE, "mensaje de WebSocket"),
            WsClosed { reason, .. } => max_len(reason, limits::MAX_WS_REASON, "motivo de cierre"),
            AutofillFill { values, .. } => check(crate::autofill::valid_fill(values), "autorrelleno"),
            FontData { file, shared, frozen } => {
                check(*file < limits::MAX_FONT_FILES, "archivo de fuente")?;
                check(shared.is_some() || !frozen, "fuente sin seccion")?;
                check(shared.is_none_or(|(_, len)| len > 0 && len <= limits::MAX_FONT_BYTES), "fuente compartida")
            }
            _ => Ok(()),
        }
    }
}

impl ToBrowser {
    pub fn encode(&self) -> Vec<u8> {
        let mut w = Writer::new();
        w.u16(PROTOCOL_VERSION);
        self.put(&mut w);
        w.buf
    }

    /// Decodifica y valida un mensaje del renderer (hostil).
    pub fn decode(data: &[u8]) -> Result<ToBrowser, DecodeError> {
        if data.len() > limits::MAX_TO_BROWSER {
            return Err(DecodeError::TooLong("mensaje"));
        }
        let mut r = Reader::new(data);
        let v = r.u16()?;
        if v != PROTOCOL_VERSION {
            return Err(DecodeError::Version(v));
        }
        let m = ToBrowser::get(&mut r)?;
        r.finish()?;
        m.validate()?;
        Ok(m)
    }

    pub fn validate(&self) -> Result<(), DecodeError> {
        use ToBrowser::*;
        match self {
            FrameReady { buffer, damage, .. } => {
                check(*buffer < SurfaceLayout::BUFFERS, "buffer")?;
                check(damage.len() <= limits::MAX_DAMAGE_RECTS, "zonas danadas")?;
                check(damage.iter().all(Rect::is_sane), "rectangulo")
            }
            TitleChanged { title, .. } => max_len(title, limits::MAX_TITLE, "titulo"),
            FaviconChanged { width, height, rgba, .. } => {
                check((1..=limits::MAX_FAVICON_SIDE).contains(width) && (1..=limits::MAX_FAVICON_SIDE).contains(height), "icono")?;
                check(rgba.0.len() == *width as usize * *height as usize * 4, "pixeles del icono")
            }
            HoverLink { url, .. } => url.as_ref().map_or(Ok(()), |u| check_url(u)),
            UploadChunk { offset, data, .. } => {
                let end = offset.checked_add(data.0.len() as u64);
                check(!data.0.is_empty() && data.0.len() <= limits::MAX_DATA_CHUNK && end.is_some_and(|e| e <= limits::MAX_UPLOAD_BODY), "subida")
            }
            FileChoose { accept, .. } => max_len(accept, limits::MAX_ACCEPT, "accept"),
            FileRead { len, offset, .. } => {
                check((1..=limits::MAX_DATA_CHUNK as u32).contains(len) && offset.checked_add(u64::from(*len)).is_some(), "lectura de archivo")
            }
            Navigate { url, method, body, content_type, upload, files, .. } => {
                check_url(url)?;
                check_upload(body, upload)?;
                check_spans(body, upload, files)?;
                check(!method.is_empty() && method.len() <= 32 && method.bytes().all(|b| b.is_ascii_alphabetic()), "metodo")?;
                content_type.as_ref().map_or(Ok(()), |c| {
                    max_len(c, 256, "tipo")?;
                    no_controls(c, "tipo")
                })
            }
            Dialog { kind, message, default_text, .. } => {
                // El de salida lo abre el navegador, nunca un renderer.
                check(*kind != DialogKind::BeforeUnload, "dialogo")?;
                max_len(message, limits::MAX_DIALOG_TEXT, "dialogo")?;
                max_len(default_text, limits::MAX_DIALOG_TEXT, "dialogo")
            }
            MediaPanel { panel: Some(p), .. } => {
                // Hasta cuatro bytes por cada uno de los 512 caracteres que manda el renderer.
                check([&p.title, &p.artist, &p.album].into_iter().all(|s| s.len() <= 2048), "panel de medios")?;
                check(p.position_ms <= p.duration_ms, "panel de medios")
            }
            ContextMenu { info, .. } => {
                info.link_url.as_ref().map_or(Ok(()), |u| check_url(u))?;
                info.src_url.as_ref().map_or(Ok(()), |u| check_url(u))?;
                max_len(&info.link_text, limits::MAX_TITLE, "texto del enlace")?;
                max_len(&info.selection, limits::MAX_CLIPBOARD_TEXT, "seleccion")?;
                check(info.media_flags < 16, "banderas de medios")?;
                check(info.edit_flags < 128, "banderas de edicion")
            }
            LoadStateChanged { progress, .. } => check((0.0..=1.0).contains(progress), "progreso"),
            FindResult { matches, active, .. } => check(*active <= *matches, "resultado de busqueda"),
            SetCookie { line, .. } => {
                max_len(line, limits::MAX_COOKIE_LINE, "cookie")?;
                no_controls(line, "cookie")
            }
            Storage { op, .. } | SessionStorage { op, .. } => match op {
                StorageOp::Get { key } | StorageOp::Remove { key } => max_len(key, limits::MAX_STORAGE_ITEM, "clave"),
                StorageOp::Set { key, value } => max_len(key, limits::MAX_STORAGE_ITEM, "clave").and(max_len(value, limits::MAX_STORAGE_ITEM, "valor")),
                _ => Ok(()),
            },
            Console { message, source, .. } => {
                max_len(message, limits::MAX_CONSOLE_TEXT, "consola")?;
                max_len(source, limits::MAX_URL, "origen")
            }
            SharedWorker { url, name, csp_src, source, .. } => {
                check_url(url)?;
                // Solo los `blob:` mandan su script.
                check(source.as_ref().is_none_or(|s| url.starts_with("blob:") && s.0.len() <= limits::MAX_MESSAGE), "script de un SharedWorker")?;
                max_len(name, limits::MAX_WORKER_NAME, "nombre de worker")?;
                check_csp(csp_src)
            }
            Fetch { url, method, headers, body, csp_src, upload, request, keepalive, files, .. } => {
                check_spans(body, upload, files)?;
                check_url(url)?;
                check_csp(csp_src)?;
                check(!method.is_empty() && method.len() <= 32 && method.bytes().all(|b| b.is_ascii_graphic()), "metodo")?;
                check_headers(headers)?;
                // Lo que sigue al documento (`keepalive`) cabe entero en la peticion.
                check(upload.is_none_or(|u| u.0 == *request && !*keepalive), "subida")?;
                check_upload(body, upload)
            }
            FontRequest { file } => check(*file < limits::MAX_FONT_FILES, "archivo de fuente"),
            MediaOpen { url, mime, csp_src, .. } => {
                check_url(url)?;
                check_csp(csp_src)?;
                max_len(mime, 256, "tipo de medio")?;
                no_controls(mime, "tipo de medio")
            }
            MediaCommand { command, .. } => check(command.is_valid(), "orden de medios"),
            MediaMse { op, .. } => check(op.is_valid(), "MediaSource"),
            AudioOpen { sample_rate, .. } => check((MIN_AUDIO_RATE..=MAX_AUDIO_RATE).contains(sample_rate), "frecuencia de audio"),
            MetaPolicy { policy, .. } => max_len(policy, limits::MAX_META_CSP, "politica"),
            FrameSandbox { sandbox, .. } => check(*sandbox <= crate::sandbox::ALL, "sandbox"),
            FrameNavigate { url, srcdoc, name, sandbox, look, allow, .. } => {
                check_url(url)?;
                check(srcdoc.as_ref().is_none_or(|s| s.len() <= limits::MAX_SRCDOC), "srcdoc")?;
                max_len(name, limits::MAX_WINDOW_NAME, "nombre de marco")?;
                max_len(allow, limits::MAX_FRAME_ALLOW, "allow")?;
                check(*sandbox <= crate::sandbox::ALL && look.is_valid(), "sandbox o margenes")
            }
            FramePlacements { frames, .. } => {
                check(frames.len() <= limits::MAX_FRAMES_PER_DOCUMENT, "demasiados marcos")?;
                check(
                    frames
                        .iter()
                        .all(|f| f.rect.is_sane() && f.clip.is_sane() && f.covers.len() <= limits::MAX_FRAME_COVERS && f.covers.iter().all(Rect::is_sane)),
                    "marco",
                )
            }
            Window { op, .. } => check(op.is_valid(), "ventana"),
            PostMessage { target_origin, data, ports, target, .. } => {
                check(target.is_valid(), "ventana")?;
                max_len(target_origin, limits::MAX_ORIGIN, "origen de destino")?;
                check(!target_origin.is_empty(), "origen de destino")?;
                check(data.0.len() <= limits::MAX_MESSAGE && ports.len() <= limits::MAX_MESSAGE_PORTS, "mensaje")
            }
            PortMessage { data, ports, .. } => check(data.0.len() <= limits::MAX_MESSAGE && ports.len() <= limits::MAX_MESSAGE_PORTS, "mensaje"),
            MessagePart { data, .. } => check(data.0.len() <= limits::MAX_MESSAGE && !data.0.is_empty(), "trozo de mensaje"),
            MessageBody { data, .. } => check(data.0.len() <= limits::MAX_MESSAGE, "datos de mensaje"),
            Gl { ctx, data, .. } => check(data.0.len() <= limits::MAX_GL_MESSAGE && (*ctx != 0 || data.0.is_empty()), "webgl"),
            Idb { data, .. } => check(data.0.len() <= limits::MAX_IDB_CHUNK && !data.0.is_empty(), "indexeddb"),
            Broadcast { op, .. } => check(op.is_valid(), "BroadcastChannel"),
            Locks { op, .. } => check(op.is_valid(), "Web Locks"),
            Credentials { op, .. } => check(op.is_valid(), "claves de acceso"),
            Capture { op: CaptureOp::Open { exact, ideal, .. }, .. } => {
                check(exact.len() <= crate::capture::MAX_ID && ideal.len() <= crate::capture::MAX_ID, "captura")
            }
            CoordGone { ctx, .. } => check(*ctx != 0, "worker"),
            Cache { data, .. } => check(data.0.len() <= limits::MAX_CACHE_CHUNK && !data.0.is_empty(), "cache storage"),
            ServiceWorker { data, .. } => check(data.0.len() <= limits::MAX_SW_CHUNK && !data.0.is_empty(), "service worker"),
            NavigateFrame { name, url, method, body, content_type, window, upload, files, .. } => {
                check_spans(body, upload, files)?;
                check(window.as_ref().is_none_or(WindowRef::is_valid), "ventana")?;
                check_url(url)?;
                max_len(name, limits::MAX_FRAME_NAME, "nombre de marco")?;
                no_controls(name, "nombre de marco")?;
                check(!method.is_empty() && method.len() <= 32 && method.bytes().all(|b| b.is_ascii_alphabetic()), "metodo")?;
                check_upload(body, upload)?;
                content_type.as_ref().map_or(Ok(()), |c| {
                    max_len(c, 256, "tipo")?;
                    no_controls(c, "tipo")
                })
            }
            WsOpen { url, protocols, .. } => {
                check_url(url)?;
                check(
                    protocols.len() <= limits::MAX_WS_PROTOCOLS
                        && protocols.iter().all(|p| !p.is_empty() && p.len() <= 256 && p.bytes().all(|b| b.is_ascii_graphic())),
                    "subprotocolos",
                )
            }
            WsSend { data, .. } => check(data.0.len() <= limits::MAX_WS_SEND, "mensaje de WebSocket"),
            WsClose { code, reason, .. } => {
                check(code.is_none_or(|c| c == 1000 || (3000..=4999).contains(&c)), "codigo de cierre")?;
                max_len(reason, limits::MAX_WS_REASON, "motivo de cierre")
            }
            VideoLayers { videos, gl, .. } => {
                check(videos.len() <= 16 && videos.iter().all(|v| v.dest.is_sane() && v.area.is_sane() && v.dest.width > 0 && v.dest.height > 0), "videos")?;
                check(
                    gl.len() <= 16
                        && gl.iter().all(|l| {
                            l.ctx != 0
                                && l.dest.is_sane()
                                && l.area.is_sane()
                                && l.dest.width > 0
                                && l.dest.height > 0
                                && (l.backdrop == 0 || l.backdrop & 0xFF == 0xFF)
                                && usize::from(l.after) <= videos.len()
                        }),
                    "lienzos WebGL",
                )
            }
            ClipboardWrite { data, .. } => check(data.is_valid(), "portapapeles"),
            ClipboardPixels { data, .. } => check(data.0.len() <= limits::MAX_CLIPBOARD_CHUNK, "portapapeles"),
            SameDocumentNavigation { url, key, id, state, history_state, .. } => {
                check(key.len() <= limits::MAX_HISTORY_KEY && id.len() <= limits::MAX_HISTORY_KEY, "historial")?;
                check(state.0.len() <= limits::MAX_HISTORY_STATE && history_state.0.len() <= limits::MAX_HISTORY_STATE, "historial")?;
                check_url(url)
            }
            HistoryTraverse { key, .. } | HistoryTraverseCanceled { key, .. } => max_len(key, limits::MAX_HISTORY_KEY, "historial"),
            HistoryNavigationState { state, .. } => check(state.0.len() <= limits::MAX_HISTORY_STATE, "historial"),
            ScrollPosition { x, y, .. } => check(x.is_finite() && y.is_finite(), "desplazamiento"),
            FormState { state, .. } => check(state.is_valid(), "formularios"),
            HistoryGo { delta, .. } => check(delta.abs() <= 1000, "historial"),
            TextInputState { caret, .. } => check(caret.is_sane(), "cursor de texto"),
            AutofillFocus { field, .. } => check(field.as_ref().is_none_or(|f| f.rect.is_sane()), "campo de autorrelleno"),
            FormSubmitted { form, .. } => check(form.is_valid(), "formulario enviado"),
            _ => Ok(()),
        }
    }
}
