//! Aplicacion: ventanas, pestanas, navegacion, descargas, perfil y bucle de eventos.

mod bfcache;
pub use crate::cmdline::{ChildLaunch, Options, parse_args};
pub use crate::commands as cmd;
mod files;
mod legacy;
pub mod nav;
mod passkeys;
pub use crate::omnibox;
pub(crate) mod pages;
mod paint;
pub(crate) mod permissions;
mod popups;
pub mod tab;
pub mod window;

pub use crate::dates::{civil as pages_civil, local_civil};

use crate::download_queue::DownloadQueue;
use crate::host::fonts::FontShare;
use crate::host::gpu_memory;
use crate::host::{GoneReason, HostConfig, NetContext, PageEvent, PageOptions, Processes, SiteKey};
use crate::inbox::{Inbox, Waker};
use crate::instance::{Claim, Launch};
use crate::profile::{self, DownloadRecord, Profile, SessionTab, SessionWindow};
use crate::storage::LocalStorage;
use crate::strings as s;
use crate::ui::Fonts;
use cmd::{Cmd, PageAction, SettingChange};
use nav::{AppMsg, Decision, ErrorKind, InFlight, Input};
use rsm_net::{Canceller, Client, Config, Request};
use rsm_protocol::{EditCommand, StopFindAction};
use rsm_sys::window::{Event, EventLoop, FrameOptions, TimerId, Window, WindowAttributes, WindowEvent};
use rsm_url::Url;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, Instant};
use tab::{Entry, Internal, NavInFlight, Security, Tab, Transition, View};
use window::{BrowserWindow, Focus, Overlay};

/// Cuentas de este navegador (diagnostico: modo de prueba). No son estaticas: en un binario de
/// pruebas arrancan varios, y cada uno cuenta lo suyo.
#[derive(Default)]
pub(crate) struct Counts {
    /// Presentaciones de lienzos WebGL compuestos por la GPU que pidieron volver a presentar la
    /// ventana.
    pub gl_frames: std::cell::Cell<u64>,
    /// Pinturas de ventana presentadas por GDI, sin el proceso de GPU.
    pub gdi_frames: std::cell::Cell<u64>,
    /// Veces que una pagina se dio por colgada.
    pub hangs: std::cell::Cell<u64>,
}

/// Niveles de zoom (como Chrome).
pub const ZOOM_LEVELS: [f32; 17] = [0.25, 0.33, 0.5, 0.67, 0.75, 0.8, 0.9, 1.0, 1.1, 1.25, 1.5, 1.75, 2.0, 2.5, 3.0, 4.0, 5.0];
/// Pestanas cerradas recordadas.
const MAX_CLOSED: usize = 25;
pub struct Download {
    pub id: u64,
    pub incognito: bool,
    pub rec: DownloadRecord,
    pub cancel: Option<Canceller>,
    /// `ETag` fuerte o `Last-Modified` de la respuesta, para reanudar sin mezclar versiones.
    pub validator: Option<String>,
    /// Bytes que quedaron en el archivo temporal tras un fallo de red: se puede reanudar.
    pub partial: Option<u64>,
    /// Por que fallo, si no fue la red ni el disco.
    pub(crate) reason: Option<&'static str>,
}

impl Download {
    /// Una guardada en el perfil. Lo que quedo a medias en otra sesion no se puede reanudar: fuera
    /// el temporal.
    pub(crate) fn saved(rec: DownloadRecord) -> Download {
        let mut d = Download { id: rec.id, incognito: false, rec, cancel: None, validator: None, partial: None, reason: None };
        if d.rec.state != profile::DL_COMPLETE {
            d.remove_partial();
        }
        d
    }

    pub fn resumable(&self) -> bool {
        self.rec.state == profile::DL_FAILED && self.partial.is_some()
    }

    /// Borra el archivo temporal, si lo hay.
    fn remove_partial(&mut self) {
        if !self.rec.path.is_empty() {
            let _ = std::fs::remove_file(crate::downloads::partial(std::path::Path::new(&self.rec.path)));
        }
        self.partial = None;
    }
}

pub struct ClosedTab {
    pub incognito: bool,
    pub url: String,
    /// Llego de enviar un formulario.
    pub post: bool,
}

/// Video por hardware que anuncia cada proceso de GPU (normal, incognito): si ya se sabe (arranco
/// o no puede), HEVC y el mayor VP9 de 8 y de 10 bits.
pub type GpuDecoders = [(bool, bool, Option<(u32, u32)>, Option<(u32, u32)>); 2];

/// Estado compartido por todas las ventanas.
pub struct Shared {
    pub(crate) counts: Counts,
    pub fonts: Arc<FontShare>,
    pub ui: Fonts,
    pub raster: rsm_gfx::Renderer,
    pub procs: Processes,
    pub profile: Profile,
    pub custom_profile: bool,
    pub normal: NetContext,
    pub incog: Option<NetContext>,
    pub inbox: Arc<Inbox<AppMsg>>,
    pub in_flight: InFlight,
    pub downloads: Vec<Download>,
    pub closed: Vec<ClosedTab>,
    pub next_id: u64,
    pub scale_override: Option<f32>,
    /// Lo ultimo que se anuncio de video por hardware: HEVC y tamanos de VP9 de 8 y 10 bits.
    pub gpu_decoders: GpuDecoders,
    pub clipboard: bool,
    pub(crate) page_clipboard: crate::clipboard::PageClipboard,
    pub test: bool,
    /// Lo que contestara cada selector de archivos en el modo de prueba (orden `elegir`).
    pub(crate) test_files: std::collections::VecDeque<Vec<PathBuf>>,
    pub window_size: Option<(u32, u32)>,
    /// Agente de usuario de la red si se pidio uno con `--ua` (si no, el de `rsm_net`).
    pub user_agent: Option<String>,
    /// `Sec-CH-UA` si se pidieron Client Hints con `--client-hints`.
    pub client_hints: Option<rsm_net::ClientHints>,
    pub started: Instant,
    pub first_paint: Option<Duration>,
    pub waker: Waker,
    /// Gestor de contrasenas y direcciones.
    pub autofill: crate::autofill_ui::AutofillState,
    /// Origenes que ya hicieron su descarga automatica (sin gesto) desde el ultimo gesto del
    /// usuario hacia ellos, del perfil normal y del de incognito (por separado). Para todas las
    /// pestanas: las que abre una pagina no le dan descargas gratis de nuevo.
    pub auto_downloads: [Vec<String>; 2],
    /// Gesto de la proxima navegacion de una pagina, ya gastado o no (ver `PageEvent::Navigate`).
    pub(crate) next_nav_gesture: Option<bool>,
    /// Decisiones de permisos tomadas en incognito (solo `permissions`): en memoria hasta que se
    /// cierra la ultima ventana de incognito.
    pub(crate) incog_permissions: profile::Settings,
    /// Zoom por sitio elegido en incognito, solo en memoria: lo que no este aqui se hereda del
    /// perfil normal, al que nunca pasa.
    incog_zoom: std::collections::HashMap<String, f32>,
    /// Reloj de los plazos de las preguntas y denegaciones.
    pub(crate) clock: crate::question_guard::Clock,
    /// Pulsacion (pestana, `input_seq`) de la que viene la proxima navegacion de una pagina.
    next_nav_click: Option<(u64, u64)>,
}

impl Shared {
    pub(crate) fn zoom_for(&self, incognito: bool, host: &str) -> f32 {
        let own = self.incog_zoom.get(host).filter(|_| incognito).copied();
        own.unwrap_or_else(|| self.profile.settings.zoom_for(host))
    }

    pub fn ctx(&self, incognito: bool) -> &NetContext {
        if incognito { self.incog.as_ref().unwrap_or(&self.normal) } else { &self.normal }
    }

    pub fn has_downloads(&self, incognito: bool) -> bool {
        self.downloads.iter().any(|d| d.incognito == incognito)
    }

    pub fn download_progress(&self, incognito: bool) -> Option<f32> {
        let active: Vec<&Download> =
            self.downloads.iter().filter(|d| d.incognito == incognito && d.rec.state == profile::DL_IN_PROGRESS && d.rec.total > 0).collect();
        if active.is_empty() {
            return None;
        }
        let (r, t) = active.iter().fold((0u64, 0u64), |a, d| (a.0 + d.rec.received, a.1 + d.rec.total));
        Some((r as f32 / t.max(1) as f32).clamp(0.0, 1.0))
    }

    pub fn can_reopen(&self, incognito: bool) -> bool {
        self.closed.iter().any(|c| c.incognito == incognito)
    }

    pub(crate) fn id(&mut self) -> u64 {
        self.next_id += 1;
        self.next_id
    }

    pub fn dark(&self) -> bool {
        match self.profile.settings.theme {
            profile::THEME_LIGHT => false,
            profile::THEME_DARK => true,
            _ => rsm_sys::system::prefers_dark_theme(),
        }
    }
}

pub struct App {
    pub windows: Vec<BrowserWindow>,
    pub s: Shared,
    pub test: Option<crate::testmode::Runner>,
    fast_timer: Option<TimerId>,
    last_save: Instant,
    /// Lo que hay escrito en disco de las pestanas (ver `session_store`).
    pub(crate) written: crate::session_store::Written,
    /// La marca `restaurando` mientras cargan las pestanas recien restauradas.
    restoring: Option<PathBuf>,
    last_mem: Instant,
    low_mem: Option<rsm_sys::system::LowMemoryMonitor>,
    pub exiting: bool,
    /// Pruebas: el guion acabo porque un paso agoto su espera.
    script_failed: bool,
    /// Se esta repitiendo una navegacion de la pagina que ya paso por `beforeunload` (ver `leave`).
    pub(crate) leave_replay: bool,
    /// Descargas que esperan plaza.
    pub(crate) waiting: DownloadQueue,
    /// La ventana flotante de un video, si la hay.
    pub floating: Option<Box<crate::page_pip::Floating>>,
}

/// Idiomas que se piden a los sitios en esta sesion: siguen al de la interfaz si lo eligio el
/// usuario y, si salio de Windows, los de Windows (`locale::site_languages`).
static LANGUAGES: std::sync::Mutex<Vec<String>> = std::sync::Mutex::new(Vec::new());

pub(crate) fn requested_languages() -> Vec<String> {
    let chosen = LANGUAGES.lock().map(|l| l.clone()).unwrap_or_default();
    if chosen.is_empty() { rsm_sys::system::preferred_languages().unwrap_or_default() } else { chosen }
}

/// Idioma de la interfaz, como Chrome: `--lang`, si no el elegido en Configuracion y, si no, el de la
/// interfaz de Windows (espanol si lo es; ingles en cualquier otro caso).
pub fn choose_language(opt: Option<rsm_strings::Lang>, permissions: &[(String, u32)], windows: &[String]) -> rsm_strings::Lang {
    use crate::locale::{UI_LANGUAGE_EN, UI_LANGUAGE_ES, ui_language};
    use rsm_strings::Lang;
    opt.unwrap_or_else(|| match ui_language(permissions) {
        UI_LANGUAGE_EN => Lang::En,
        UI_LANGUAGE_ES => Lang::Es,
        _ => Lang::from_ui_languages(windows),
    })
}

/// Entorno de los renderers: el pedido, mas el de la identidad (con las Client Hints que de
/// verdad se usan, las mismas que la red).
fn renderer_launch_env(opts: &Options) -> Vec<(std::ffi::OsString, std::ffi::OsString)> {
    let mut env = opts.renderer_env.clone();
    if opts.no_webgl2 {
        env.push((crate::renderer::webgl::ENV_NO_WEBGL2.into(), "1".into()));
    }
    env.extend(crate::identity::renderer_env(opts.user_agent, opts.window_chrome, opts.effective_client_hints()));
    env
}

/// Borra las cookies del filtro y, con ellas, las preferencias de Client Hints (`Accept-CH`):
/// si no, un sitio guardaria unos bits de identidad que sobrevivirian al borrado.
fn clear_cookies(client: &rsm_net::Client, filter: &rsm_net::ClearFilter) {
    client.cookies().clear_matching(filter);
    client.clear_client_hints(filter);
}

fn net_context(profile: &Profile, incognito: bool, user_agent: Option<&str>, client_hints: Option<&rsm_net::ClientHints>) -> NetContext {
    let languages = requested_languages();
    let cfg = Config {
        incognito,
        profile_dir: if incognito { None } else { profile.net_dir() },
        accept_language: crate::locale::accept_language(&languages),
        user_agent: user_agent.map_or_else(rsm_net::default_user_agent, str::to_string),
        client_hints: client_hints.cloned(),
        keep_session_cookies: !incognito && profile.settings.startup == crate::profile::STARTUP_CONTINUE,
        ..Config::default()
    };
    let client = Client::new(cfg.clone()).unwrap_or_else(|_| Client::new(Config { profile_dir: None, incognito: true, ..cfg }).expect("cliente en memoria"));
    NetContext { client, storage: Arc::new(LocalStorage::new()), incognito }
}

/// Proceso de GPU segun el ajuste. En modo de prueba, `RSM_GPU_PRUEBA` (comportamiento del
/// proceso de GPU, ver [`crate::gpu::ENV_TEST`]) y `RSM_GPU_BLOQUEO` (fabricante en
/// hexadecimal que se pone en la lista de bloqueo) permiten provocar fallos.
fn gpu_config(opts: &Options, profile: &Profile) -> crate::host::gpu::GpuConfig {
    let mut c = crate::host::gpu::GpuConfig { enabled: !opts.no_gpu && crate::host::scripts::gpu_enabled(&profile.settings.permissions), ..Default::default() };
    if opts.test_script.is_some() {
        if let Some(v) = opts.gpu_test.clone().or_else(|| std::env::var(crate::gpu::ENV_TEST).ok()) {
            c.launch_env.push((crate::gpu::ENV_TEST.into(), v.into()));
        }
        let env_block = std::env::var("RSM_GPU_BLOQUEO").ok().and_then(|v| u32::from_str_radix(v.trim_start_matches("0x"), 16).ok());
        if let Some(v) = opts.gpu_block_vendor.or(env_block) {
            c.extra_blocklist.push((v, None, None));
        }
        c.start_cpu_limit = opts.gpu_start_cpu;
        c.crash_window = opts.gpu_crash_window;
    }
    if let Some(l) = &opts.child_launch {
        c.launch_args = Some(l.gpu.clone());
    }
    c
}

/// Ejecuta la aplicacion. Devuelve el codigo de salida.
pub fn run(opts: Options, started: Instant) -> i32 {
    if let Some(code) = crate::cmdline::without_profile(&opts) {
        return code;
    }
    let profile_dir = opts.profile_dir.clone().or_else(profile::default_dir);
    // Un navegador por perfil. Las pruebas por guion nunca hablan con uno ya abierto.
    let request = Launch { incognito: opts.incognito, urls: opts.urls.clone() };
    let forward = opts.test_script.is_none() || opts.handoff_in_test;
    // Las versiones publicadas antes de esta no se anunciaban: con el perfil de siempre se mira si
    // hay una abierta. En las pruebas cuenta la ruta entera: otra copia de las mismas pruebas en
    // marcha se llama igual.
    let own = std::env::current_exe().ok().and_then(|p| if opts.test_script.is_some() { Some(p) } else { p.file_name().map(PathBuf::from) });
    let own = own.map(|p| p.to_string_lossy().into_owned());
    let mut older = Vec::new();
    if forward && !opts.custom_profile && (opts.test_script.is_none() || opts.profile_answer.is_some()) {
        older.extend(own.as_deref());
        if opts.test_script.is_none() {
            older.push("rsmium.exe");
        }
    }
    let ask = |what| {
        if opts.test_script.is_some() || opts.profile_answer.is_some() {
            return opts.profile_answer == Some(true);
        }
        // En el idioma del navegador; el perfil solo se lee.
        let settings = profile_dir.as_deref().map(profile::saved_settings).unwrap_or_default();
        let languages = rsm_sys::system::preferred_languages().unwrap_or_default();
        rsm_strings::set_lang(choose_language(opts.lang, &settings.permissions, &languages));
        crate::instance::dialog(what)
    };
    let instance = match profile_dir.as_deref().map(|d| crate::instance::claim(d, &request, forward, &older, &ask)) {
        Some(Claim::Forwarded) => return 0,
        Some(Claim::NotOpened) => return 5,
        Some(Claim::Run(guard)) => guard,
        None => None,
    };
    let el = match EventLoop::new() {
        Ok(el) => el,
        Err(e) => {
            eprintln!("rsmium: bucle de eventos: {e}");
            return 1;
        }
    };
    let proxy = el.proxy();
    let waker: Waker = Arc::new(move || {
        let _ = proxy.wake();
    });
    if let Some((_, name)) = &instance {
        el.listen(name);
    }
    let fonts = Arc::new(FontShare::system());
    // Con varios archivos del perfil tomados, el arranque no espera la suma de todos.
    let patience = rsm_sys::replace::share_wait(Duration::from_millis(250));
    let mut profile = match profile_dir.clone() {
        Some(d) => Profile::open_with(&d, Some(crate::host::scripts::ScriptPolicy::reset_site_settings)),
        None => Profile::memory(),
    };
    let windows_languages = rsm_sys::system::preferred_languages().unwrap_or_default();
    let ui_lang = choose_language(opts.lang, &profile.settings.permissions, &windows_languages);
    rsm_strings::set_lang(ui_lang);
    if let Ok(mut l) = LANGUAGES.lock() {
        let chosen = opts.lang.is_some() || crate::locale::ui_language(&profile.settings.permissions) != crate::locale::UI_LANGUAGE_SYSTEM;
        *l = crate::locale::site_languages(ui_lang.code(), chosen, &windows_languages);
    }
    // Las pruebas no tocan el registro del usuario.
    if let Some(d) = &profile_dir
        && opts.test_script.is_none()
    {
        legacy::spawn_cleanup(d);
    }
    let user_agent = opts.user_agent.map(crate::identity::UaVariant::user_agent);
    let hints = opts.effective_client_hints();
    let client_hints = hints.map(crate::identity::net_client_hints);
    let normal = net_context(&profile, false, user_agent.as_deref(), client_hints.as_ref());
    crate::unread::open_stored(&mut profile, &normal);
    crate::host::storage_access::load(&profile.settings.permissions, normal.client.cookies());
    crate::host::storage_access::apply_third_party(&profile.settings.permissions, normal.client.cookies(), false);
    let mut cfg = HostConfig {
        log_console: opts.log_console,
        // En modo de prueba nunca suena nada: el audio va a un sumidero que solo lo mide.
        media: crate::host::media::MediaConfig {
            null_audio: opts.test_script.is_some(),
            launch_args: opts.child_launch.as_ref().map(|l| l.media.clone()),
            extensions: crate::host::scripts::webm_allowed(&profile.settings.permissions),
            ..Default::default()
        },
        launch_args: opts.child_launch.as_ref().map_or_else(|| HostConfig::default().launch_args, |l| l.renderer.clone()),
        passkeys: passkeys::provider(opts.test_script.is_some()),
        // En las pruebas el proceso de captura entra por la misma puerta que el de medios.
        capture: crate::capture::config(opts.test_script.is_some(), profile.dir.as_deref(), opts.child_launch.as_ref().map(|l| l.media.clone())),
        devices: crate::devices::providers(opts.test_script.is_some()),
        // El formulario local de las pruebas va por http://127.0.0.1.
        autofill_loopback_http: opts.test_script.is_some(),
        gpu: gpu_config(&opts, &profile),
        launch_failures: opts.renderer_launch_failures,
        net_log: crate::testmode::net_log(&opts),
        launch_env: {
            let mut env = renderer_launch_env(&opts);
            env.push((rsm_strings::ENV_LANG.into(), ui_lang.code().into()));
            env
        },
        ..HostConfig::default()
    };
    // Las pruebas comprueban a que accion vale cada pulsacion, no cuanto dura: que la carga del
    // equipo no decida el resultado.
    if opts.test_script.is_some() {
        cfg.user_activation = std::time::Duration::from_secs(600);
    }
    if let Some(limit) = opts.input_hang_timeout {
        cfg.input_hang_timeout = limit;
    }
    let mut procs = Processes::new(cfg, fonts.clone(), waker.clone());
    if let Some(d) = &profile.dir {
        procs.idb.open_profile(&d.join("IndexedDB"), true);
        procs.cache.open_profile(&d.join("Cache Storage"), true);
        procs.open_service_workers(&d.join("Service Workers"), true);
    }
    procs.media.remember_gpu(profile.dir.as_deref().and_then(gpu_memory::load));
    let languages = crate::locale::navigator_languages(&requested_languages());
    procs.scripts.load(&profile.settings.permissions, &languages);
    // Sin saber donde lo apago el usuario, ninguna pagina ejecuta JavaScript hasta leer los ajustes.
    procs.scripts.enabled &= !profile.settings_unread();
    let test = opts.test_script.is_some();
    let raster = rsm_gfx::Renderer::new(rsm_gfx::RenderOptions::default(), 4 << 20, 1 << 20);
    let s = Shared {
        counts: Counts::default(),
        ui: Fonts::new(fonts.db.clone()),
        fonts,
        raster,
        procs,
        profile,
        custom_profile: opts.custom_profile,
        normal,
        incog: None,
        inbox: Inbox::new(waker.clone()),
        in_flight: Arc::new(std::sync::atomic::AtomicUsize::new(0)),
        downloads: Vec::new(),
        auto_downloads: [Vec::new(), Vec::new()],
        next_nav_gesture: None,
        incog_permissions: profile::Settings::default(),
        incog_zoom: Default::default(),
        clock: Default::default(),
        next_nav_click: None,
        closed: Vec::new(),
        next_id: 0,
        scale_override: opts.scale,
        gpu_decoders: [(false, false, None, None); 2],
        clipboard: !test,
        page_clipboard: crate::clipboard::PageClipboard::new(!test),
        test,
        test_files: Default::default(),
        window_size: opts.window_size,
        user_agent,
        client_hints,
        started,
        first_paint: None,
        waker,
        autofill: crate::autofill_ui::AutofillState::open(profile_dir.as_deref(), test),
    };
    drop(patience);
    let mut app = App {
        leave_replay: false,
        waiting: DownloadQueue::default(),
        floating: None,
        windows: Vec::new(),
        s,
        test: None,
        fast_timer: None,
        last_save: Instant::now(),
        written: Default::default(),
        restoring: None,
        last_mem: Instant::now(),
        low_mem: rsm_sys::system::LowMemoryMonitor::new().ok(),
        exiting: false,
        script_failed: false,
    };
    app.close_older_session();
    for rec in app.s.profile.downloads.clone() {
        app.s.next_id = app.s.next_id.max(rec.id);
        app.s.downloads.push(Download::saved(rec));
    }
    if let Some(script) = &opts.test_script {
        match crate::testmode::Runner::load(script) {
            Ok(r) => app.test = Some(r),
            Err(e) => {
                eprintln!("rsmium: guion de prueba: {e}");
                return 2;
            }
        }
    }
    // Lo que la sesion anterior no llegara a borrar (se corto), antes de cargar nada.
    app.clear_on_exit();
    // Ventanas iniciales: la sesion (sin cargar nada) o pestana nueva, y lo pedido.
    app.launch(&el, opts.incognito, opts.urls.clone());
    if app.windows.is_empty() {
        return 3;
    }
    let _ = el.set_timer(Duration::from_millis(250));
    if app.test.is_some() {
        let _ = el.set_timer(Duration::from_millis(40));
    }
    let r = el.run(|ev| app.event(&el, ev));
    el.stop_listening();
    app.shutdown();
    if let Err(e) = &r {
        eprintln!("rsmium: bucle de eventos: {e}");
    }
    if app.script_failed {
        return crate::testmode::EXIT_WAIT_EXHAUSTED;
    }
    i32::from(r.is_err())
}

impl App {
    fn event(&mut self, el: &EventLoop, ev: Event) {
        match ev {
            Event::Window { id, event } if self.floating.as_ref().is_some_and(|f| f.id() == id) => {
                if self.test.is_none()
                    || !matches!(event, WindowEvent::MouseMove { .. } | WindowEvent::MouseLeave | WindowEvent::MouseDown { .. } | WindowEvent::MouseUp { .. })
                {
                    self.floating_event(event);
                }
            }
            Event::Window { id, event } => {
                let Some(w) = self.windows.iter().position(|x| x.win.id() == id) else { return };
                // En modo de prueba solo cuenta el raton del guion: el del usuario puede estar
                // encima de la ventana y moveria el puntero de la pagina a destiempo.
                if self.test.as_ref().is_some_and(|t| !t.mouse_allowed(&event)) {
                    return;
                }
                self.window_event(el, w, event);
            }
            Event::Wake => self.pump(el),
            Event::Timer(_) => self.tick(el),
            // Otro arranque del navegador con este perfil (ver `instance`).
            Event::Message(data) => {
                if let Some(r) = Launch::decode(&data)
                    && !self.exiting
                    && let Some(w) = self.launch(el, r.incognito, r.urls)
                    && !self.s.test
                {
                    self.windows[w].win.activate();
                }
            }
        }
        self.settle_dialogs();
        self.pip_sync();
        if self.exiting {
            // Lo que llegue ya no se atendera: quien lo envie abrira su propio navegador.
            el.stop_listening();
            el.exit();
        }
    }

    pub fn window_event(&mut self, el: &EventLoop, w: usize, ev: WindowEvent) {
        match &ev {
            WindowEvent::CloseRequested => {
                self.close_window_asking(w, 0);
                return;
            }
            WindowEvent::RedrawRequested => {
                self.paint(w);
                return;
            }
            WindowEvent::ScaleChanged { dpi } => {
                if self.s.scale_override.is_none() {
                    self.windows[w].scale = *dpi as f32 / 96.0;
                }
                self.windows[w].redraw();
            }
            WindowEvent::ThemeChanged { dark } if self.s.profile.settings.theme == profile::THEME_SYSTEM => self.apply_theme(Some(*dark)),
            WindowEvent::Moved { .. } => self.push_screen(w),
            WindowEvent::Focused(f) => {
                for p in self.windows[w].tabs.iter().filter_map(|t| t.page) {
                    self.s.procs.set_window_focused(p, *f);
                }
            }
            _ => {}
        }
        if let WindowEvent::Resized { state, .. } = &ev
            && let Some(p) = self.windows[w].tab().page
        {
            // Ventana minimizada: la pagina pasa a segundo plano.
            self.s.procs.set_visible(p, *state != rsm_sys::window::SizeState::Minimized);
        }
        let id = self.windows[w].win.id();
        let mut cmds = Vec::new();
        self.windows[w].on_event(&self.s, &ev, &mut cmds);
        for c in cmds {
            // Una orden puede cerrar ventanas: se vuelve a buscar la de origen.
            let Some(w) = self.windows.iter().position(|x| x.win.id() == id) else { return };
            self.exec(el, w, c);
        }
    }

    pub(crate) fn apply_theme(&mut self, system: Option<bool>) {
        let dark = system.filter(|_| self.s.profile.settings.theme == profile::THEME_SYSTEM).unwrap_or_else(|| self.s.dark());
        self.s.procs.set_color_scheme(dark);
        for win in &mut self.windows {
            win.dark = dark;
            let t = win.theme();
            win.win.set_frame_options(frame_options(t));
            win.redraw();
        }
    }

    /// Pantalla, area de trabajo y ventana reales para la pestana activa de la ventana `w` y sus
    /// marcos (`screen`, `outerWidth`, `screenX`...). El anfitrion solo los envia si cambian.
    pub(crate) fn push_screen(&mut self, w: usize) {
        if let Some(page) = self.windows[w].tab().page {
            self.push_screen_to(w, page);
        }
    }

    /// Lo mismo para una pagina concreta de la ventana `w` (una recien creada, antes de que
    /// corra ningun script: si no, `screenX` y compania valdrian 0 hasta el primer repintado).
    fn push_screen_to(&mut self, w: usize, page: rsm_protocol::PageId) {
        let win = &self.windows[w];
        // Minimizada no esta en ningun sitio: sus paginas siguen viendo el ultimo.
        if win.win.is_minimized() {
            return;
        }
        let r = |r: rsm_sys::window::Rect| rsm_protocol::Rect::new(r.x, r.y, r.width, r.height);
        let (screen, avail, window) = (r(win.win.monitor_rect()), r(win.win.monitor_work_area()), r(win.win.frame_rect()));
        self.s.procs.set_tab_screen(page, screen, avail, window);
    }

    /// Ajusta el tamano de la pagina activa y pinta.
    fn paint(&mut self, w: usize) {
        self.guard_fullscreen();
        let bm = self.s.profile.settings.show_bookmarks_bar;
        let home = self.s.profile.settings.show_home_button;
        let dl = self.s.has_downloads(self.windows[w].incognito);
        let win = &mut self.windows[w];
        win.compute_layout(bm, home, dl);
        if let Some(page) = win.tab().page {
            let (_, _, cw, ch) = win.layout.content_px;
            self.s.procs.resize(page, cw, ch, win.scale);
        }
        self.push_screen(w);
        self.windows[w].paint(&self.s);
        self.confirm_indicators(w);
        if self.s.first_paint.is_none() {
            self.s.first_paint = Some(self.s.started.elapsed());
            // Lo que cuesta preparar la validacion de certificados, fuera de la primera conexion, y ya
            // con la ventana pintada. El hilo no se espera; si no arranca, la prepara esa conexion.
            let _ = std::thread::Builder::new().name("rsm-cert-prepare".into()).spawn(rsm_sys::tls::prepare_verifier);
        }
    }

    /// Mensajes de los hilos de red y de los renderers.
    fn pump(&mut self, el: &EventLoop) {
        for m in self.s.inbox.drain(4096) {
            self.on_msg(el, m);
        }
        let mut evs = Vec::new();
        self.s.procs.poll(&mut evs);
        for e in evs {
            self.on_page_event(el, e);
        }
        if !self.s.inbox.is_empty() {
            self.s.inbox.wake();
        }
        // El proceso de GPU arranco, murio, se relanzo o entrego una superficie: cada ventana
        // afectada se repinta y decide.
        for w in &mut self.windows {
            w.release_covered_surface();
            if w.gpu_needs_paint(&self.s) {
                w.full_damage = true;
                w.win.request_redraw();
            }
        }
        // El video de cada perfil solo se decodifica en su proceso de GPU mientras una ventana del
        // perfil lo usa para presentar.
        for incognito in [false, true] {
            let composing = self.windows.iter().any(|w| w.incognito == incognito && w.gpu.is_some());
            self.s.procs.media.set_gpu_compositing(incognito, composing);
        }
        // Los videos solo de GPU que esperaban a que arrancara su proceso.
        self.s.procs.media.poll_gpu();
        // Si cambia lo que decodifica un proceso de GPU, los renderers de su perfil lo saben
        // (canPlayType, isTypeSupported).
        let caps = |g: &crate::host::gpu::GpuHost| (g.decided(), g.dxva_hevc(), g.dxva_vp9(false), g.dxva_vp9(true));
        let decoders = [caps(&self.s.procs.gpu), caps(&self.s.procs.gpu_incognito)];
        if self.s.gpu_decoders != decoders {
            self.s.gpu_decoders = decoders;
            gpu_memory::note(&self.s.procs.media, &self.s.procs.gpu, self.s.profile.dir.as_deref());
            self.s.procs.media.refresh_formats();
        }
        // Cada video, en la GPU solo si el navegador lo compone debajo de una ventana por GPU (la
        // de incognito, en su propio proceso de GPU).
        let mut shown: Vec<(rsm_protocol::PageId, rsm_protocol::PlayerId)> = self
            .windows
            .iter()
            .filter(|w| w.gpu.is_some())
            .filter_map(|w| w.tab().page)
            .flat_map(|page| self.s.procs.videos(page).iter().map(move |v| (page, v.player)))
            .collect();
        // La ventana flotante lo compone como las demas; sin GPU, necesita los fotogramas.
        if let Some(f) = &self.floating {
            let video = (f.video.page, f.video.player);
            shown.retain(|x| *x != video);
            if f.has_gpu() {
                shown.push(video);
            }
        }
        self.s.procs.media.reconcile(|page, player| shown.contains(&(page, player)));
    }

    /// Los botones de atras o adelante que llevan apretados lo bastante sacan su menu.
    pub(crate) fn tick_history_press(&mut self) {
        let now = self.s.clock.now();
        for w in &mut self.windows {
            w.tick_history_press(now);
        }
    }

    fn tick(&mut self, el: &EventLoop) {
        self.pump(el);
        self.s.autofill.tick(self.s.clipboard);
        self.tick_permissions();
        self.release_held_downloads();
        self.tick_fullscreen();
        self.tick_history_press();
        self.tick_recording();
        let loading = self.windows.iter().any(|w| w.tabs.iter().any(|t| t.loading));
        let soon = loading || self.recording_soon() || self.windows.iter().any(|w| w.history_press.is_some());
        if soon && self.fast_timer.is_none() {
            self.fast_timer = el.set_timer(Duration::from_millis(60)).ok();
        } else if !soon && let Some(t) = self.fast_timer.take() {
            el.kill_timer(t);
        }
        for win in &mut self.windows {
            if win.tabs.iter().any(|t| t.loading) {
                win.damage(rsm_gfx::Rect::new(0.0, 0.0, win.layout.w, window::STRIP_H));
            }
        }
        if !loading && let Some(m) = self.restoring.take() {
            let _ = std::fs::remove_file(m);
        }
        if self.last_save.elapsed() > Duration::from_secs(5) {
            self.last_save = Instant::now();
            self.save();
        }
        if self.last_mem.elapsed() > Duration::from_secs(5) {
            self.last_mem = Instant::now();
            let low =
                self.low_mem.as_ref().is_some_and(|m| m.is_low().unwrap_or(false)) || rsm_sys::system::memory_status().is_ok_and(|m| m.load_percent >= 92);
            if low {
                // Antes que descartar pestanas, lo que solo sirve para volver atras.
                if self.windows.iter().any(|w| w.tabs.iter().any(|t| !t.bfcache.is_empty())) {
                    self.evict_all_bfcache();
                } else {
                    self.discard_one();
                }
            }
            self.prune_bfcache();
        }
        if let Some(mut r) = self.test.take() {
            let done = r.step(self, el);
            if done {
                self.script_failed = r.exhausted();
                self.exiting = true;
            } else {
                self.test = Some(r);
            }
        }
    }

    pub fn save(&mut self) {
        self.reread_profile(false);
        self.s.profile.save();
        self.s.normal.client.retry_pending();
        self.s.procs.idb.flush();
        self.s.procs.cache.flush();
        self.s.procs.flush_service_workers();
        self.s.autofill.save();
        self.s.profile.flush_storage(&self.s.normal.storage);
        // La sesion es la de las ventanas normales. Sin ninguna abierta no se toca: queda la de la
        // ultima que hubo, aunque sigan las de incognito (como Chrome). Se compara con la
        // guardada y asi entra todo lo que cambie (pestana activa, orden, tamano...).
        if self.windows.iter().any(|w| !w.incognito) {
            let sess = self.session();
            if sess != self.s.profile.session || self.s.profile.session_unsaved {
                self.s.profile.save_session(sess);
            }
            self.save_tab_data();
        }
    }

    fn session(&self) -> Vec<SessionWindow> {
        self.kept_tabs()
            .into_iter()
            .map(|(w, kept)| {
                let (size, maximized) = w.win.normal_placement();
                let active = w.tabs.iter().take(w.active).filter(|t| t.url().is_some()).count().min(kept.len() - 1) as u32;
                let tabs = kept.into_iter().filter_map(|t| Some(SessionTab { url: t.url()?.as_str().into(), title: t.title(), pinned: t.pinned })).collect();
                SessionWindow { tabs, active, bounds: (size.x, size.y), size: (size.width, size.height), maximized }
            })
            .collect()
    }

    fn shutdown(&mut self) {
        self.reread_profile(true);
        self.save();
        if let Some(m) = self.restoring.take() {
            let _ = std::fs::remove_file(m);
        }
        self.clear_on_exit();
        self.s.procs.cache.flush_wait();
        if let Err(e) = self.s.normal.client.close() {
            eprintln!("rsmium: cookies sin guardar: {e}");
        }
        // Lo del perfil que no se pudo escribir antes, una vez mas.
        if !(self.s.profile.save() && self.s.profile.flush_storage(&self.s.normal.storage)) {
            eprintln!("rsmium: perfil sin guardar");
        }
        // Lo que quede a medias no sobrevive a la sesion: se cancela y se borra el temporal.
        for d in &mut self.s.downloads {
            if let Some(c) = d.cancel.take() {
                c.cancel();
            }
            if d.rec.state != profile::DL_COMPLETE {
                d.remove_partial();
            }
        }
        self.s.procs.shutdown();
        self.windows.clear();
    }

    // --------------------------------------------------------------------------------------
    // Ventanas y pestanas
    // --------------------------------------------------------------------------------------

    fn create_window(&mut self, el: &EventLoop, incognito: bool) -> Option<usize> {
        if incognito && self.s.incog.is_none() {
            let incog = net_context(&self.s.profile, true, self.s.user_agent.as_deref(), self.s.client_hints.as_ref());
            incog.client.cookies().inherit_site_rules(self.s.normal.client.cookies());
            crate::host::storage_access::apply_third_party(&self.s.profile.settings.permissions, incog.client.cookies(), true);
            self.s.incog = Some(incog);
        }
        let dark = self.s.dark();
        let (dw, dh) = self.s.window_size.unwrap_or((1200, 800));
        let n = self.windows.len() as i32;
        let attrs = WindowAttributes {
            title: s::APP_NAME.into(),
            size: (dw, dh),
            position: if self.s.test { Some((30 + n * 30, 30 + n * 30)) } else { None },
            min_size: (480, 320),
            frame: frame_options(if incognito {
                &crate::ui::theme::INCOGNITO
            } else if dark {
                &crate::ui::theme::DARK
            } else {
                &crate::ui::theme::LIGHT
            }),
            visible: true,
            activate: !self.s.test,
            accept_files: true,
            background: if dark || incognito { 0x20_21_24 } else { 0xDF_E3_E7 },
        };
        let win = Window::new(el, &attrs).ok()?;
        let scale = match self.s.scale_override {
            Some(sc) => {
                // Tamano fisico = DIP x escala forzada.
                let (iw, ih) = win.inner_size();
                let (tw, th) = ((dw as f32 * sc) as i32, (dh as f32 * sc) as i32);
                let o = win.outer_rect();
                win.set_outer_rect(rsm_sys::window::Rect::new(o.x, o.y, o.width + tw - iw as i32, o.height + th - ih as i32));
                sc
            }
            None => win.scale_factor(),
        };
        let mut bw = BrowserWindow::new(win, incognito, scale, dark);
        bw.settings_notice = self.s.profile.settings_unread();
        let (w, h) = bw.win.inner_size();
        bw.w = w;
        bw.h = h;
        self.windows.push(bw);
        Some(self.windows.len() - 1)
    }

    pub fn open_window(&mut self, el: &EventLoop, incognito: bool, urls: Vec<String>) -> Option<usize> {
        let w = self.create_window(el, incognito)?;
        if urls.is_empty() {
            let t = self.new_tab(w, 0, true);
            self.navigate_internal(w, t, Internal::NewTab, Transition::Typed);
            self.windows[w].focus_omnibox(Some(String::new()));
        }
        self.add_tabs(w, &urls);
        Some(w)
    }

    /// Pestanas nuevas al final de la ventana, con la primera delante.
    fn add_tabs(&mut self, w: usize, urls: &[String]) {
        for (i, u) in urls.iter().enumerate() {
            let at = self.windows[w].tabs.len();
            let t = self.new_tab(w, at, i == 0);
            self.go(w, t, u);
        }
    }

    /// Abre lo que se pide al arrancar, en otro arranque con el navegador abierto o con «Ventana
    /// nueva», como Chrome, y devuelve la ventana:
    /// - sin ninguna normal abierta y con «continuar donde lo dejaste», vuelve la ultima sesion, con
    ///   las direcciones en pestanas nuevas de la ultima ventana usada;
    /// - con direcciones, en pestanas nuevas de la ultima ventana usada de su clase;
    /// - si no, en una ventana nueva.
    fn launch(&mut self, el: &EventLoop, incognito: bool, urls: Vec<String>) -> Option<usize> {
        let restore = !incognito
            && self.windows.iter().all(|w| w.incognito)
            && self.s.profile.settings.startup == profile::STARTUP_CONTINUE
            && !self.s.profile.session.is_empty();
        if restore {
            let saved = self.saved_tab_data();
            for (k, sw) in self.s.profile.session.clone().iter().enumerate() {
                self.restore_window(el, sw, k, &saved);
            }
        }
        let used = self.windows.iter().enumerate().filter(|(_, w)| w.incognito == incognito).max_by_key(|(_, w)| w.focus_seq);
        let opened = match used.map(|(i, _)| i).filter(|_| restore || !urls.is_empty()) {
            Some(w) => {
                self.add_tabs(w, &urls);
                Some(w)
            }
            None => self.open_window(el, incognito, urls),
        };
        if restore {
            self.load_restored();
        }
        opened
    }

    /// Carga la pestana delantera de cada ventana recien restaurada, como Chrome. Si la vez
    /// anterior el navegador cayo mientras lo hacia (queda la marca), no carga nada solo: una
    /// pagina que lo tumbe no puede impedir que vuelva a arrancar.
    fn load_restored(&mut self) {
        let marker = self.s.profile.dir.as_ref().map(|d| d.join("restaurando"));
        if let Some(m) = &marker {
            if m.exists() {
                let _ = std::fs::remove_file(m);
                return;
            }
            let _ = std::fs::write(m, b"");
        }
        self.restoring = marker;
        for w in 0..self.windows.len() {
            let t = self.windows[w].active;
            if !self.windows[w].incognito && matches!(self.windows[w].tabs[t].view, View::Unloaded) {
                self.reload(w, t, false);
            }
        }
    }

    /// `k`: su posicion en la sesion, para lo que `saved` tiene de cada pestana.
    fn restore_window(&mut self, el: &EventLoop, sw: &SessionWindow, k: usize, saved: &crate::session_store::SavedTabs) {
        let Some(w) = self.create_window(el, false) else { return };
        for (i, st) in sw.tabs.iter().enumerate() {
            let Ok(url) = Url::parse(&st.url) else { continue };
            let t = self.new_tab(w, i, false);
            let tab = &mut self.windows[w].tabs[t];
            tab.pinned = st.pinned;
            saved.restore(tab, k, i, st, &url);
            // Sin cargar: las delanteras las carga `load_restored` y las demas, al activarlas.
            tab.view = match Internal::from_url(&url) {
                Some(i) => View::Internal(i),
                None => View::Unloaded,
            };
            tab.security = if tab.is_internal().is_some() { Security::Internal } else { Security::None };
        }
        if self.windows[w].tabs.is_empty() {
            let t = self.new_tab(w, 0, true);
            self.navigate_internal(w, t, Internal::NewTab, Transition::Typed);
        }
        let a = (sw.active as usize).min(self.windows[w].tabs.len() - 1);
        self.windows[w].active = a;
        let win = &self.windows[w].win;
        let work = win.monitor_work_area();
        let (sx, sy) = sw.size;
        if sx >= 480 && sy >= 320 {
            let (bx, by) = sw.bounds;
            let x = bx.clamp(work.x - sx / 2, work.x + work.width - 100);
            let y = by.clamp(work.y, work.y + work.height - 100);
            win.set_outer_rect(rsm_sys::window::Rect::new(x, y, sx.min(work.width + 32), sy.min(work.height + 32)));
        }
        if sw.maximized {
            self.windows[w].win.maximize();
        }
    }

    pub(crate) fn close_window(&mut self, w: usize) {
        if w >= self.windows.len() {
            return;
        }
        if !self.windows[w].incognito && self.windows.iter().filter(|x| !x.incognito).count() == 1 {
            // Ultima ventana normal: se guarda su sesion.
            self.save();
        }
        let win = self.windows.remove(w);
        for t in &win.tabs {
            self.drop_tab_resources(t);
        }
        if win.incognito && !self.windows.iter().any(|x| x.incognito) {
            // Sin ventanas de incognito: se olvida todo su estado.
            self.s.procs.close_profile_requests(true);
            self.s.incog = None;
            self.s.procs.idb.forget_incognito();
            self.s.procs.cache.forget_incognito();
            for d in self.s.downloads.iter_mut().filter(|d| d.incognito) {
                if let Some(c) = d.cancel.take() {
                    c.cancel();
                }
                if d.rec.state != profile::DL_COMPLETE {
                    d.remove_partial();
                }
            }
            self.s.downloads.retain(|d| !d.incognito);
            self.waiting.forget(true);
            self.s.closed.retain(|c| !c.incognito);
            self.s.incog_permissions = Default::default();
            self.s.incog_zoom.clear();
            self.s.auto_downloads[1].clear();
            // Su proceso de GPU tambien: la proxima sesion de incognito empieza con uno nuevo.
            self.s.procs.gpu_incognito.shutdown();
        }
        // Sin ventanas normales se acabo su sesion, aunque quede alguna de incognito.
        if !win.incognito && !self.windows.iter().any(|x| !x.incognito) {
            self.clear_on_exit();
        }
    }

    fn drop_tab_resources(&mut self, t: &Tab) {
        if let Some(n) = &t.nav {
            if let Some(c) = &n.cancel {
                c.cancel();
            }
            if let Some(d) = &n.decide {
                let _ = d.send(Decision::Cancel);
            }
        }
        if let Some(p) = t.page {
            self.s.procs.close_page(p);
        }
        for c in &t.bfcache {
            self.s.procs.close_page(c.page);
        }
        self.s.procs.tab_closed(t.id);
    }

    pub fn new_tab(&mut self, w: usize, at: usize, select: bool) -> usize {
        let id = self.s.id();
        let win = &mut self.windows[w];
        let at = at.min(win.tabs.len());
        // Las fijadas van siempre delante.
        let pinned = win.tabs.iter().filter(|t| t.pinned).count();
        let at = at.max(pinned);
        win.tabs.insert(at, Tab::new(id));
        if win.active >= at && !win.tabs.is_empty() && win.tabs.len() > 1 {
            win.active += 1;
        }
        if select {
            self.activate_tab(w, at);
        }
        self.windows[w].redraw();
        at
    }

    pub fn activate_tab(&mut self, w: usize, i: usize) {
        let win = &mut self.windows[w];
        if i >= win.tabs.len() {
            return;
        }
        for (j, t) in win.tabs.iter_mut().enumerate() {
            if j != i
                && let Some(p) = t.page
            {
                // Al volver no se ensena lo anterior: la entrada ya es para lo nuevo.
                t.held = None;
                self.s.procs.set_visible(p, false);
            }
        }
        let win = &mut self.windows[w];
        win.active = i;
        win.tabs[i].last_active = Instant::now();
        win.close_find();
        win.blur_omnibox();
        win.overlay = None;
        win.focus = Focus::Content;
        win.page_focus = None;
        if let Some(p) = win.tabs[i].page {
            let bm = self.s.profile.settings.show_bookmarks_bar;
            let home = self.s.profile.settings.show_home_button;
            let dl = self.s.has_downloads(win.incognito);
            win.compute_layout(bm, home, dl);
            let (_, _, cw, ch) = win.layout.content_px;
            self.s.procs.resize(p, cw, ch, win.scale);
            self.s.procs.set_visible(p, true);
        }
        let win = &mut self.windows[w];
        if win.tabs[i].is_internal() == Some(Internal::NewTab) {
            win.focus_omnibox(Some(String::new()));
        }
        win.win.set_title(&win.tabs[i].window_title());
        win.redraw();
        // Pestana descartada o restaurada: se carga al activarla el usuario.
        if matches!(self.windows[w].tabs[i].view, View::Unloaded) {
            self.reload(w, i, false);
        }
    }

    pub fn close_tab(&mut self, w: usize, i: usize) {
        let Some(win) = self.windows.get_mut(w) else { return };
        if i >= win.tabs.len() {
            return;
        }
        let tab = win.tabs.remove(i);
        let incog = win.incognito;
        if let Some(u) = tab.url().filter(|u| Internal::from_url(u) != Some(Internal::NewTab)) {
            self.s.closed.push(ClosedTab { incognito: incog, url: u.as_str().into(), post: tab.entry().is_some_and(|e| e.post) });
            if self.s.closed.len() > MAX_CLOSED {
                self.s.closed.remove(0);
            }
        }
        self.drop_tab_resources(&tab);
        let win = &mut self.windows[w];
        if win.tabs.is_empty() {
            self.close_window(w);
            if self.windows.is_empty() {
                self.exiting = true;
            }
            return;
        }
        let next = if i < win.active { win.active - 1 } else { win.active };
        let next = next.min(win.tabs.len() - 1);
        self.activate_tab(w, next);
    }

    fn discard_one(&mut self) {
        let mut best: Option<(usize, usize, Instant)> = None;
        for (wi, win) in self.windows.iter().enumerate() {
            for (ti, t) in win.tabs.iter().enumerate() {
                if ti == win.active || t.pinned || t.page.is_none() || !matches!(t.view, View::Web) || t.loading {
                    continue;
                }
                if best.is_none_or(|b| t.last_active < b.2) {
                    best = Some((wi, ti, t.last_active));
                }
            }
        }
        if let Some((w, t, _)) = best {
            self.discard(w, t);
        }
    }

    /// Descarta una pestana inactiva: termina su pagina y la recarga al activarla.
    pub fn discard(&mut self, w: usize, t: usize) {
        self.evict_tab_bfcache(w, t);
        let tab = &mut self.windows[w].tabs[t];
        if let Some(p) = tab.page.take() {
            self.s.procs.close_page(p);
        }
        tab.view = View::Unloaded;
        tab.drop_permissions();
        self.windows[w].redraw();
    }

    // --------------------------------------------------------------------------------------
    // Navegacion
    // --------------------------------------------------------------------------------------

    pub(crate) fn cancel_nav(&mut self, w: usize, t: usize) {
        if let Some(page) = self.windows[w].tabs[t].page {
            self.s.procs.drop_navigation_uploads(page);
        }
        if let Some(n) = self.windows[w].tabs[t].nav.take() {
            if let Some(c) = n.cancel {
                c.cancel();
            }
            if let Some(d) = n.decide {
                let _ = d.send(Decision::Cancel);
            }
            if let Some((page, doc)) = n.doc {
                self.s.procs.document_end(page, doc, Some(rsm_protocol::NetErrorCode::Aborted));
            }
        }
    }

    /// Texto escrito o URL de un marcador: URL o busqueda.
    pub fn go(&mut self, w: usize, t: usize, text: &str) {
        match nav::classify(text) {
            Some(Input::Url(u)) => self.navigate(w, t, u, Transition::Typed, None),
            Some(Input::Search(q)) => {
                let url = self.s.profile.settings.search_url(&q);
                if let Ok(u) = Url::parse(&url) {
                    self.navigate(w, t, u, Transition::Typed, None);
                }
            }
            None => {}
        }
    }

    pub(crate) fn navigate_internal(&mut self, w: usize, t: usize, i: Internal, tr: Transition) {
        self.cancel_nav(w, t);
        let Ok(url) = Url::parse(i.url()) else { return };
        let tab = &mut self.windows[w].tabs[t];
        if let Some(p) = tab.page.take() {
            self.s.procs.close_page(p);
        }
        tab.commit_entry(Entry { url, title: s::internal_title(i).into(), favicon: None, post: false, doc: None, state: Default::default() }, tr, false);
        tab.view = View::Internal(i);
        tab.drop_permissions();
        tab.security = Security::Internal;
        tab.loading = false;
        tab.scroll = 0.0;
        tab.hover_url = None;
        tab.zoom = 1.0;
        tab.hung = false;
        let win = &mut self.windows[w];
        win.page_ui.search = Default::default();
        win.page_ui.advanced = false;
        win.page_focus = None;
        if t == win.active {
            let title = format!("{} - {}", s::internal_title(i), s::APP_NAME);
            win.win.set_title(&title);
        }
        win.redraw();
    }

    pub fn navigate(&mut self, w: usize, t: usize, url: Url, tr: Transition, req: Option<Request>) {
        if url.scheme() == "rsm" {
            match Internal::from_url(&url) {
                Some(i) => return self.navigate_internal(w, t, i, tr),
                None => return self.show_error(w, t, url, ErrorKind::Unsupported("rsm".into()), tr),
            }
        }
        if !matches!(url.scheme(), "http" | "https" | "file" | "data") {
            let sch = url.scheme().to_string();
            return self.show_error(w, t, url, ErrorKind::Unsupported(sch), tr);
        }
        let Ok(saved) = self.stored_response(w, t, &url, tr, req.as_ref()) else { return };
        self.cancel_nav(w, t);
        // Lo que escribe el usuario no hereda el estado que pidio la pagina.
        if matches!(tr, Transition::Typed | Transition::Generated) {
            self.windows[w].tabs[t].pending_state = None;
        }
        let incog = self.windows[w].incognito;
        // Sin peticion de la pagina: la pide la interfaz (el usuario).
        let ui = req.is_none();
        let from_page = !ui && !matches!(tr, Transition::Reload | Transition::BackForward(_));
        let mut r = req.unwrap_or_else(|| Request::navigate(url.clone()));
        let initiator = r.initiator.as_ref().map(|o| o.serialize());
        let idempotent = matches!(r.method, rsm_net::Method::Get | rsm_net::Method::Head) && r.body.is_empty();
        let post = r.method == rsm_net::Method::Post;
        let sent = crate::repost::resendable(&r);
        // Cada pulsacion del usuario vale para una navegacion con gesto, como en Chrome (el
        // proceso navegador da por buena cualquiera en los segundos siguientes): las demas de la
        // misma pulsacion son de la pagina. La interfaz siempre es del usuario.
        let gesture = self.s.next_nav_gesture.take().unwrap_or(ui || r.user_activated);
        let click = self.s.next_nav_click.take();
        if tr == Transition::Reload {
            r.cache = crate::commands::reload_cache(r.cache);
        }
        let fetch = match &saved {
            Some(crate::repost::Keep::Replay(s, _)) => s.fetch(&url),
            _ => self.s.procs.fetch_tab(self.windows[w].tabs[t].id, &self.s.ctx(incog).clone(), r),
        };
        let nav_id = self.s.id();
        let cancel = fetch.canceller();
        let tab_id = self.windows[w].tabs[t].id;
        let decide = nav::spawn(fetch, self.s.inbox.clone(), self.s.in_flight.clone(), tab_id, nav_id);
        let tab = &mut self.windows[w].tabs[t];
        // Una navegacion del usuario descarta la descarga que esperaba permiso y devuelve a los
        // sitios su descarga automatica. Las de la pagina no: no puede quitar la pregunta.
        if gesture {
            if let Some(p) = tab.download_prompt.take() {
                p.reject();
            }
            if let Some(o) = &initiator {
                self.s.auto_downloads[incog as usize].retain(|a| a != o);
            }
        }
        tab.nav = Some(NavInFlight {
            id: nav_id,
            url,
            transition: tr,
            cancel: Some(cancel),
            idempotent,
            decide: Some(decide),
            doc: None,
            replace: false,
            started: Instant::now(),
            gesture,
            from_page,
            click,
            initiator,
            held: None,
            sandbox: 0,
            post,
            keep: saved,
            sent,
        });
        tab.loading = true;
        tab.progress = 0.05;
        tab.load_start = Instant::now();
        let win = &mut self.windows[w];
        if t == win.active && win.focus == Focus::Omnibox {
            win.blur_omnibox();
        }
        win.redraw();
    }

    fn show_error(&mut self, w: usize, t: usize, url: Url, kind: ErrorKind, tr: Transition) {
        let tab = &mut self.windows[w].tabs[t];
        if let Some(p) = tab.page.take() {
            self.s.procs.close_page(p);
        }
        let dangerous = matches!(kind, ErrorKind::Cert { .. });
        // Un renderer que se cayo o no pudo arrancar deja su propio titulo en la pestana (las
        // demas paginas de error muestran el sitio, como en Chrome).
        let title = if matches!(kind, ErrorKind::Crashed(_)) { crate::strings::CRASH_TITLE.to_string() } else { String::new() };
        tab.commit_entry(Entry { url, title, favicon: None, post: false, doc: None, state: Default::default() }, tr, false);
        tab.view = View::Error(kind);
        // El enlace bajo el raton era de la pagina que se va.
        tab.hover_url = None;
        tab.drop_permissions();
        tab.security = if dangerous { Security::Dangerous } else { Security::None };
        tab.loading = false;
        tab.nav = None;
        tab.scroll = 0.0;
        tab.hung = false;
        self.windows[w].page_ui.advanced = false;
        self.windows[w].redraw();
    }

    pub fn reload(&mut self, w: usize, t: usize, hard: bool) {
        let tab = &self.windows[w].tabs[t];
        let Some(e) = tab.entry() else { return };
        let url = e.url.clone();
        if let Some(i) = Internal::from_url(&url) {
            return self.navigate_internal(w, t, i, Transition::Reload);
        }
        let mut r = Request::navigate(url.clone());
        if hard {
            r.cache = rsm_net::CacheMode::Reload;
        }
        self.navigate(w, t, url, Transition::Reload, Some(r));
    }

    /// `user`: desde la interfaz (no lo pide la pagina).
    pub(crate) fn go_history(&mut self, w: usize, t: usize, delta: i32, user: bool) {
        let tab = &mut self.windows[w].tabs[t];
        let Some(i) = tab.index else { return };
        let j = if user {
            // La interfaz se salta lo que la pagina anadio sin gesto, y sus gestos anteriores
            // dejan de valer para anadir mas.
            let Some(j) = tab.interface_target(delta) else { return };
            tab.activated = false;
            j
        } else {
            let j = i as i64 + i64::from(delta);
            if j < 0 || j as usize >= tab.entries.len() {
                return;
            }
            j as usize
        };
        self.traverse_to(w, t, j, user);
    }

    /// Desde el menu de atras y adelante: la entrada elegida, aunque los botones la salten.
    fn go_to_entry(&mut self, w: usize, t: usize, j: usize, key: &str) {
        let tab = &mut self.windows[w].tabs[t];
        let found = tab.entries.get(j).filter(|e| e.state.key == key).map(|_| j).or_else(|| tab.entries.iter().position(|e| e.state.key == key));
        if let Some(j) = found.filter(|&j| Some(j) != tab.index) {
            tab.activated = false;
            self.traverse_to(w, t, j, true);
        }
    }

    /// Recorre el historial hasta la entrada `j`.
    fn traverse_to(&mut self, w: usize, t: usize, j: usize, user: bool) {
        let tab = &self.windows[w].tabs[t];
        // A otro documento: el que se deja ve `navigate` (`history.back()` ya lo aviso el).
        if user && tab.same_document_index(j).is_none() {
            let key = tab.entries[j].state.key.clone();
            if let Some((page, (_, doc))) = tab.page.zip(tab.index.and_then(|i| tab.entries.get(i)?.doc)) {
                self.s.procs.traversal_leaving(page, doc, key);
            }
        }
        if self.restore_cached(w, t, j, user) {
            return;
        }
        let tab = &self.windows[w].tabs[t];
        let url = tab.entries[j].url.clone();
        // Otra entrada del mismo documento: `popstate`, sin recargar nada.
        if let Some((page, doc, index)) = tab.same_document_index(j) {
            self.cancel_nav(w, t);
            let tab = &mut self.windows[w].tabs[t];
            let cancelable = tab.ask_traversal(j, user);
            let view = tab.history_view_at(j);
            if self.s.procs.restore_same_document(page, doc, &url, index, view, crate::host::Traversal { user, cancelable }) {
                let tab = &mut self.windows[w].tabs[t];
                tab.index = Some(j);
                tab.loading = tab.nav.is_some();
                self.windows[w].redraw();
                return;
            }
        }
        match Internal::from_url(&url) {
            Some(int) => self.navigate_internal(w, t, int, Transition::BackForward(j)),
            None => self.navigate(w, t, url, Transition::BackForward(j), None),
        }
    }

    pub(crate) fn find_tab(&self, id: u64) -> Option<(usize, usize)> {
        for (wi, w) in self.windows.iter().enumerate() {
            if let Some(ti) = w.tabs.iter().position(|t| t.id == id) {
                return Some((wi, ti));
            }
        }
        None
    }

    pub(crate) fn find_page(&self, page: rsm_protocol::PageId) -> Option<(usize, usize)> {
        for (wi, w) in self.windows.iter().enumerate() {
            if let Some(ti) = w.tabs.iter().position(|t| t.page == Some(page)) {
                return Some((wi, ti));
            }
        }
        None
    }

    fn on_msg(&mut self, el: &EventLoop, m: AppMsg) {
        let _ = el;
        match m {
            AppMsg::NavHead { tab, nav, head } => self.on_nav_head(tab, nav, *head),
            AppMsg::NavData { tab, nav, data } => {
                self.s.in_flight.fetch_sub(data.len().min(self.s.in_flight.load(std::sync::atomic::Ordering::Acquire)), std::sync::atomic::Ordering::AcqRel);
                if let Some((w, t)) = self.find_tab(tab)
                    && let Some(n) = &mut self.windows[w].tabs[t].nav
                    && n.id == nav
                    && let Some((page, doc)) = crate::repost::received(n, &data)
                    && !self.s.procs.document_data(page, doc, &data)
                {
                    self.cancel_nav(w, t);
                }
            }
            AppMsg::NavDone { tab, nav, timing } => {
                if let Some((w, t)) = self.find_tab(tab) {
                    let tb = &mut self.windows[w].tabs[t];
                    if tb.nav.as_ref().is_some_and(|n| n.id == nav) {
                        if let Some(n) = tb.nav.take()
                            && let Some((page, doc)) = n.doc
                        {
                            self.s.procs.document_timing(page, doc, &timing);
                            self.s.procs.document_end(page, doc, None);
                            self.keep_response(w, t, (page, doc), n.keep);
                        } else {
                            tb.loading = false;
                        }
                        self.windows[w].redraw();
                    }
                }
            }
            AppMsg::NavError { tab, nav, error } => {
                let Some((w, t)) = self.find_tab(tab) else { return };
                let tb = &mut self.windows[w].tabs[t];
                if !tb.nav.as_ref().is_some_and(|n| n.id == nav) {
                    return;
                }
                let n = tb.nav.take().expect("navegacion");
                if let Some((page, doc)) = n.doc {
                    self.s.procs.document_end(page, doc, Some(rsm_protocol::NetErrorCode::Failed));
                    tb.loading = false;
                    self.windows[w].redraw();
                    return;
                }
                if matches!(error, rsm_net::NetError::Cancelled) {
                    tb.loading = false;
                    self.windows[w].redraw();
                    return;
                }
                let incog = self.windows[w].incognito;
                let hsts = n.url.host_str().is_some_and(|h| self.s.ctx(incog).client.hsts().is_known(h));
                let kind = nav::error_kind(&error, &n.url, hsts);
                self.show_error(w, t, n.url, kind, n.transition);
                self.windows[w].tabs[t].mark_sent(n.post, n.sent, n.sandbox);
                self.trim_kept(incog);
            }
            AppMsg::DlProgress { id, received, total } => {
                if let Some(d) = self.s.downloads.iter_mut().find(|d| d.id == id) {
                    d.rec.received = received;
                    if let Some(t) = total {
                        d.rec.total = t;
                    }
                }
                for w in &mut self.windows {
                    w.damage_strip();
                    if w.tab().is_internal() == Some(Internal::Downloads) || matches!(w.overlay, Some(Overlay::Downloads)) {
                        w.redraw();
                    }
                }
            }
            AppMsg::DlDone { id, result, partial } => {
                let mut rec = None;
                if let Some(d) = self.s.downloads.iter_mut().find(|d| d.id == id) {
                    d.cancel = None;
                    d.partial = partial.filter(|_| d.rec.state != profile::DL_CANCELLED);
                    if let Some(n) = d.partial {
                        d.rec.received = n;
                    }
                    match result {
                        Ok(p) => {
                            d.rec.state = profile::DL_COMPLETE;
                            d.rec.path = p.display().to_string();
                            d.rec.name = p.file_name().map(|n| n.to_string_lossy().into_owned()).unwrap_or_default();
                            d.rec.total = d.rec.received;
                        }
                        Err(_) if d.rec.state == profile::DL_CANCELLED => d.remove_partial(),
                        Err(_) => d.rec.state = profile::DL_FAILED,
                    }
                    if !d.incognito {
                        rec = Some(d.rec.clone());
                    }
                }
                if let Some(r) = rec {
                    self.s.profile.downloads.retain(|x| x.id != r.id);
                    self.s.profile.downloads.push(r);
                    self.s.profile.dirty_downloads = true;
                }
                self.start_queued_downloads();
                for w in &mut self.windows {
                    w.redraw();
                }
            }
        }
    }

    pub(crate) fn on_nav_head(&mut self, tab: u64, nav: u64, head: rsm_net::ResponseHead) {
        let Some((w, t)) = self.find_tab(tab) else { return };
        let incog = self.windows[w].incognito;
        let tb = &mut self.windows[w].tabs[t];
        let Some(n) = tb.nav.as_mut().filter(|n| n.id == nav) else { return };
        let Some(decide) = n.decide.clone() else { return };
        // Con service workers la red no sigue las redirecciones: otro salto, que vuelve a buscar
        // quien responde.
        if let Some(next) = head.next {
            let _ = decide.send(Decision::Cancel);
            return self.follow_redirect(w, t, *next);
        }
        if matches!(head.status, 204 | 205) {
            let _ = decide.send(Decision::Cancel);
            tb.nav = None;
            tb.loading = false;
            self.windows[w].redraw();
            return;
        }
        if Self::should_download(&head, self.s.procs.scripts.pdf_viewer) {
            // La pidio un documento aislado sin `allow-downloads`: como en Chrome, no pasa nada.
            if !rsm_protocol::sandbox::allows(n.sandbox, rsm_protocol::sandbox::DOWNLOADS) {
                let _ = decide.send(Decision::Cancel);
                tb.nav = None;
                tb.loading = false;
                self.windows[w].redraw();
                return;
            }
            return self.automatic_download(w, t, head, decide);
        }
        // El documento que se deja, a la cache de ida y vuelta si puede (no al recargar ni al
        // sustituir la entrada).
        let park = self.windows[w].tabs[t].nav.as_ref().is_some_and(|n| !n.replace && n.transition != Transition::Reload);
        let old = self.windows[w].tabs[t].page;
        let held = old.and_then(|p| self.s.procs.content(p).cloned());
        if park {
            self.park_current(w, t);
        }
        // Renderer del sitio de la URL final; un PDF, en el del visor (sin scripts: nunca aislado).
        let key = if crate::host::broker::is_pdf_mime(head.headers.get("content-type").unwrap_or("")) {
            SiteKey::for_pdf(&head.url, &rsm_url::Site::from_url(&head.url), incog)
        } else {
            self.s.procs.tab_document_key(self.windows[w].tabs[t].id, &head, incog)
        };
        let host = head.url.host_str().unwrap_or("").to_string();
        let zoom = self.s.zoom_for(incog, &host);
        let win = &mut self.windows[w];
        let bm = self.s.profile.settings.show_bookmarks_bar;
        win.compute_layout(bm, self.s.profile.settings.show_home_button, self.s.has_downloads(incog));
        let (_, _, cw, ch) = win.layout.content_px;
        let visible = t == win.active;
        let scale = win.scale;
        let tb = &mut win.tabs[t];
        let reuse = tb.page.filter(|&p| self.s.procs.page_key(p) == Some(&key));
        let page = match reuse {
            Some(p) => p,
            None => {
                if let Some(old) = tb.page.take() {
                    self.s.procs.close_page(old);
                }
                let opts = PageOptions { key, net: self.s.ctx(incog).clone(), width: cw, height: ch, scale, zoom, visible };
                match self.s.procs.create_page(opts) {
                    Ok(p) => p,
                    Err(e) => {
                        let _ = decide.send(Decision::Cancel);
                        let url = head.url.clone();
                        let tr = self.windows[w].tabs[t].nav.as_ref().map_or(Transition::Typed, |n| n.transition);
                        self.windows[w].tabs[t].nav = None;
                        return self.show_error(w, t, url, ErrorKind::Crashed(GoneReason::LaunchFailed(e)), tr);
                    }
                }
            }
        };
        self.s.procs.set_zoom(page, zoom);
        self.push_screen_to(w, page);
        // `document.referrer` con la politica aplicada, y la longitud del historial de sesion.
        let (referrer, history_length) = {
            let tb = &self.windows[w].tabs[t];
            let nav = tb.nav.as_ref();
            let referrer = head.referrer.clone().unwrap_or_default();
            let (tr, replace) = nav.map_or((Transition::Link, false), |n| (n.transition, n.replace));
            (referrer, tb.length_after(tr, replace))
        };
        // Lo ya decidido sobre su origen (y solo sobre el suyo).
        let origin = head.url.origin();
        if !origin.is_opaque() {
            self.send_site_permissions(incog, &origin.serialize());
        }
        self.s.procs.tab_page(self.windows[w].tabs[t].id, page);
        self.s.procs.set_session_storage(page, self.windows[w].tabs[t].storage_for_page());
        let kind = self.windows[w].tabs[t].nav.as_ref().map_or(0, |n| match n.transition {
            Transition::Reload => 1,
            Transition::BackForward(_) => 2,
            _ => 0,
        });
        self.s.procs.set_navigation_kind(page, kind);
        // La entrada nueva, antes de cargar: el documento ve el historial desde el principio.
        let mut entry = Entry { url: head.url.clone(), title: String::new(), favicon: None, post: head.posted, doc: None, state: Default::default() };
        // Con un origen opaco (`sandbox`, el visor de PDF) no comparte nada con las demas entradas.
        entry.state.origin = self.s.procs.opaque_document(page, &head).then(rsm_url::Origin::new_opaque);
        {
            let tb = &self.windows[w].tabs[t];
            let (tr, replace) = tb.nav.as_ref().map_or((Transition::Link, false), |n| (n.transition, n.replace));
            tb.prepare_entry(&mut entry, tr, replace);
            let view = tb.history_view_after(&entry, tr, replace);
            self.s.procs.set_history(page, view);
            self.s.procs.set_frame_forms(page, &entry.state.frames);
        }
        let Some(doc) = self.s.procs.load_document(page, &head, referrer, history_length) else {
            let _ = decide.send(Decision::Cancel);
            return;
        };
        let win = &mut self.windows[w];
        let tb = &mut win.tabs[t];
        // Con otra pagina, lo ultimo de la anterior sigue a la vista hasta su primer fotograma.
        tb.held = held.filter(|_| old != Some(page)).map(|i| (i, Instant::now()));
        if tb.held.is_some() {
            self.s.procs.hold_input(page);
        }
        tb.page = Some(page);
        tb.audible = false;
        tb.locating = false;
        if tb.muted {
            self.s.procs.set_tab_muted(page, true);
        }
        tb.zoom = zoom;
        let (tr, replace) = tb.nav.as_ref().map_or((Transition::Link, false), |n| (n.transition, n.replace));
        if let Some(n) = tb.nav.as_mut() {
            n.doc = Some((page, doc));
            n.cancel = None;
        }
        let url = head.url.clone();
        entry.doc = Some((page, doc));
        // Una navegacion de la propia pagina que anade entrada, sin gesto en ella, deja fuera
        // de atras las que se abandonan. El documento que llega empieza sin gestos.
        if tb.nav.as_ref().is_some_and(|n| n.from_page) && tr == Transition::Link && !replace {
            tb.page_adds_entry();
        }
        let no_store = head.headers.get_list("cache-control").iter().any(|d| d.trim().eq_ignore_ascii_case("no-store"));
        entry.state.no_store = no_store;
        crate::repost::answered(tb.nav.as_mut(), &head, &mut entry.state);
        tb.commit_entry(entry, tr, replace);
        tb.cacheable = matches!(url.scheme(), "http" | "https") && !no_store;
        tb.view = View::Web;
        tb.address_space = head.address_space;
        tb.security = match url.scheme() {
            "https" => head.security.tls.clone().map_or(Security::None, |i| Security::Secure(Box::new(i))),
            "http" => Security::Insecure,
            "file" => Security::File,
            _ => Security::None,
        };
        tb.hover_url = None;
        tb.find_result = (0, 0);
        tb.hung = false;
        tb.dialog = None;
        tb.drop_permissions();
        tb.opener_popup_blocked = None;
        tb.progress = 0.3;
        if !incog && matches!(url.scheme(), "http" | "https") {
            self.s.profile.history.add_visit(url.as_str(), "", tr == Transition::Typed);
            self.s.profile.dirty_history = true;
        }
        let _ = decide.send(Decision::Render);
        if visible {
            win.close_find();
            win.win.set_title(&win.tabs[t].window_title());
        }
        win.redraw();
        self.prune_bfcache();
    }

    /// El salto siguiente de una navegacion en curso.
    fn follow_redirect(&mut self, w: usize, t: usize, next: Request) {
        let (incog, tab) = (self.windows[w].incognito, self.windows[w].tabs[t].id);
        let fetch = self.s.procs.fetch_tab(tab, &self.s.ctx(incog).clone(), next);
        let (id, cancel) = (self.s.id(), fetch.canceller());
        let decide = nav::spawn(fetch, self.s.inbox.clone(), self.s.in_flight.clone(), tab, id);
        if let Some(n) = self.windows[w].tabs[t].nav.as_mut() {
            (n.id, n.cancel, n.decide) = (id, Some(cancel), Some(decide));
        }
    }

    pub(crate) fn on_page_event(&mut self, el: &EventLoop, e: PageEvent) {
        let page = match &e {
            PageEvent::Frame { page, .. }
            | PageEvent::Title { page, .. }
            | PageEvent::Favicon { page, .. }
            | PageEvent::Cursor { page, .. }
            | PageEvent::ZoomWheel { page, .. }
            | PageEvent::HoverLink { page, .. }
            | PageEvent::Navigate { page, .. }
            | PageEvent::PopupBlocked { page, .. }
            | PageEvent::Window { page, .. }
            | PageEvent::CloseWindow { page, .. }
            | PageEvent::FocusWindow { page, .. }
            | PageEvent::Dialog { page, .. }
            | PageEvent::FileChooser { page, .. }
            | PageEvent::FolderConfirm { page, .. }
            | PageEvent::ContextMenu { page, .. }
            | PageEvent::LoadState { page, .. }
            | PageEvent::FindResult { page, .. }
            | PageEvent::Permission { page, .. }
            | PageEvent::CapturePermission { page, .. }
            | PageEvent::CaptureIndicator { page, .. }
            | PageEvent::StorageAccess { page, .. }
            | PageEvent::Clipboard { page, .. }
            | PageEvent::SameDocument { page, .. }
            | PageEvent::TextInput { page, .. }
            | PageEvent::Unresponsive { page, .. }
            | PageEvent::HistoryGo { page, .. }
            | PageEvent::HistoryTraverse { page, .. }
            | PageEvent::HistoryTraverseCanceled { page, .. }
            | PageEvent::NavigationState { page, .. }
            | PageEvent::StopNavigation { page }
            | PageEvent::Scrolled { page, .. }
            | PageEvent::Form { page, .. }
            | PageEvent::FrameForm { page, .. }
            | PageEvent::Reload { page }
            | PageEvent::Download { page, .. }
            | PageEvent::Audible { page, .. }
            | PageEvent::FullscreenEnded { page }
            | PageEvent::FullscreenRequest { page, .. }
            | PageEvent::PointerLockEnded { page, .. }
            | PageEvent::PointerLockRequest { page, .. }
            | PageEvent::PictureInPictureRequest { page }
            | PageEvent::VideoFrame { page }
            | PageEvent::GlFrame { page }
            | PageEvent::Frozen { page, .. }
            | PageEvent::BeforeUnload { page, .. }
            | PageEvent::AutofillFocus { page, .. }
            | PageEvent::FormSubmitted { page, .. }
            | PageEvent::PasskeyRequest { page, .. }
            | PageEvent::LocationRequest { page, .. }
            | PageEvent::LocationInUse { page, .. }
            | PageEvent::Gone { page, .. } => *page,
        };
        // El video de la ventana flotante puede ser de un marco o de una pestana oculta.
        if let PageEvent::VideoFrame { page } = e {
            self.pip_frame(page);
        }
        if let PageEvent::Frozen { ok, .. } = e {
            return self.on_frozen(page, ok);
        }
        let Some((w, t)) = self.find_page(page) else {
            // Una pregunta de una pagina que ya no esta a la vista (quiza en la cache de ida y
            // vuelta) se contesta, para que no espere para siempre.
            if let PageEvent::Permission { request, kind, .. } = e {
                self.reply_unseen_permission(page, request, kind);
            } else if let PageEvent::CapturePermission { token, .. } = e {
                self.s.procs.capture_permission(token, None);
            } else if let PageEvent::CaptureIndicator { token: Some(token), .. } = e {
                self.s.procs.capture_indicator(token, false);
            } else if let PageEvent::Dialog { dialog, .. } = e {
                self.s.procs.dialog_reply(page, dialog, false, None);
            } else if let PageEvent::FileChooser { chooser, .. } = e {
                self.s.procs.files_chosen(chooser, None);
            } else if let PageEvent::FolderConfirm { chooser, .. } = e {
                self.s.procs.folder_confirmed(chooser, false);
            }
            if let PageEvent::FullscreenRequest { .. } = e {
                self.s.procs.fullscreen_reply(page, false);
            }
            if let PageEvent::PointerLockRequest { .. } = e {
                self.s.procs.pointer_lock_reply(page, rsm_protocol::PointerLockResult::NotFocused);
            }
            if let PageEvent::PictureInPictureRequest { .. } = e {
                self.s.procs.picture_in_picture_reply(None);
            }
            if let PageEvent::PasskeyRequest { token, .. } = e {
                self.s.procs.passkey_reply(token, None);
            }
            if let PageEvent::LocationRequest { token, .. } = e {
                self.s.procs.location_decision(token, false);
            }
            if let PageEvent::Window { window, .. } = e
                && self.s.procs.window_tab(window).is_none()
            {
                self.s.procs.window_closed(window);
            }
            return;
        };
        // Lo que la pagina pide para la pestana entera pasa antes por `beforeunload`.
        if self.windows[w].tabs[t].ignores_reload(&e) {
            return;
        }
        let leaves = match &e {
            PageEvent::Navigate { nav, .. } => nav.disposition == rsm_protocol::Disposition::CurrentTab,
            PageEvent::HistoryGo { .. } | PageEvent::HistoryTraverse { .. } | PageEvent::Reload { .. } => true,
            _ => false,
        };
        if leaves && !std::mem::take(&mut self.leave_replay) && self.page_leave_asks(w, t, &e) {
            return;
        }
        self.fullscreen_before(w, &e);
        let active = self.windows[w].active == t;
        let incog = self.windows[w].incognito;
        match e {
            PageEvent::PasskeyRequest { token, .. } => self.passkey_request(w, t, page, token),
            PageEvent::LocationRequest { token, origin, .. } => self.permission_request(
                w,
                t,
                tab::PermissionPrompt { page, request: token, kind: rsm_protocol::PermissionKind::Geolocation, origin, capture: None },
            ),
            PageEvent::LocationInUse { on, .. } => {
                self.windows[w].tabs[t].locating = on;
                self.windows[w].redraw();
            }
            PageEvent::Frame { damage, .. } => {
                if self.windows[w].tabs[t].held.take().is_some() {
                    self.windows[w].redraw();
                }
                if active {
                    let win = &mut self.windows[w];
                    let (cx, cy, _, _) = win.layout.content_px;
                    win.damage_page(damage.iter().map(|r| rsm_sys::window::Rect::new(r.x + cx, r.y + cy, r.width, r.height)));
                }
            }
            PageEvent::VideoFrame { page } => {
                if active {
                    let win = &mut self.windows[w];
                    let (cx, cy, _, _) = win.layout.content_px;
                    // Todos los videos de la pagina estan en la GPU: basta presentar de nuevo.
                    let videos = self.s.procs.videos(page);
                    if win.gpu.is_some() && !videos.is_empty() && videos.iter().all(|v| self.s.procs.media.gpu_layer(page, v.player).is_some()) {
                        win.gpu_video_dirty = true;
                        win.win.request_redraw();
                        return;
                    }
                    // Solo el rectangulo del video: ni la pagina ni la interfaz se vuelven a pintar.
                    win.damage_page(
                        self.s.procs.videos(page).iter().map(|v| rsm_sys::window::Rect::new(v.area.x + cx, v.area.y + cy, v.area.width, v.area.height)),
                    );
                }
            }
            PageEvent::PictureInPictureRequest { .. } => self.pip_request(el, w),
            PageEvent::GlFrame { .. } => {
                // La imagen nueva ya esta en el proceso de GPU: basta presentar de nuevo.
                let win = &mut self.windows[w];
                if active && win.gpu.is_some() {
                    win.gpu_video_dirty = true;
                    win.win.request_redraw();
                    self.s.counts.gl_frames.set(self.s.counts.gl_frames.get() + 1);
                }
            }
            PageEvent::Title { title, .. } => {
                let tb = &mut self.windows[w].tabs[t];
                // Una pagina que repite su titulo no rehace lo guardado.
                if tb.entry().is_some_and(|e| e.title != title)
                    && let Some(en) = tb.entry_mut()
                {
                    en.title = title.clone();
                }
                if !incog && let Some(en) = tb.entry() {
                    let u = en.url.as_str().to_string();
                    self.s.profile.history.set_title(&u, &title);
                    self.s.profile.dirty_history = true;
                }
                let win = &mut self.windows[w];
                if active {
                    win.win.set_title(&win.tabs[t].window_title());
                }
                win.damage_strip();
            }
            PageEvent::Favicon { image, .. } => {
                let tb = &mut self.windows[w].tabs[t];
                if let Some(i) = tb.index {
                    tb.entries.set_favicon(i, image);
                }
                self.windows[w].damage_strip();
            }
            PageEvent::Audible { audible, .. } => {
                self.windows[w].tabs[t].audible = audible;
                self.windows[w].damage_strip();
            }
            PageEvent::FullscreenRequest { page, origin } => self.fullscreen_request(w, t, page, origin),
            PageEvent::FullscreenEnded { page } => self.fullscreen_ended(w, page),
            PageEvent::PointerLockRequest { page, origin, unadjusted } => self.pointer_request(w, t, page, origin, unadjusted),
            PageEvent::PointerLockEnded { page, by_page } => self.pointer_ended(w, page, by_page),
            PageEvent::Cursor { cursor, .. } => {
                self.windows[w].tabs[t].cursor = cursor;
                if active && self.windows[w].hover == Some(window::Hit::Content) {
                    let c = window::sys_cursor(cursor);
                    self.windows[w].cursor = c;
                    self.windows[w].win.set_cursor(c);
                }
            }
            PageEvent::ZoomWheel { zoom_in, .. } => {
                if active {
                    self.exec(el, w, if zoom_in { Cmd::ZoomIn } else { Cmd::ZoomOut });
                }
            }
            PageEvent::HoverLink { url, .. } => {
                self.windows[w].tabs[t].hover_url = url;
                let win = &mut self.windows[w];
                let c = win.layout.content;
                win.damage(rsm_gfx::Rect::new(c.x, c.bottom() - 30.0, c.w, 30.0));
            }
            PageEvent::Navigate { nav, .. } => self.page_navigate(el, (w, t), *nav, None),
            PageEvent::Window { .. } | PageEvent::CloseWindow { .. } | PageEvent::FocusWindow { .. } => self.script_window_event(el, (w, t), e),
            PageEvent::PopupBlocked { url, sandbox, .. } => {
                self.windows[w].tabs[t].opener_popup_blocked = Some((url, sandbox));
                self.windows[w].damage_strip();
            }
            PageEvent::Dialog { dialog, kind, message, default_text, origin, embedded, .. } => {
                self.page_dialog(w, t, page, dialog, kind, &message, &default_text, (origin, embedded))
            }
            PageEvent::FileChooser { chooser, multiple, directory, accept, origin, embedded, .. } => {
                self.file_chooser(w, t, page, files::Request { chooser, multiple, directory, accept, origin, embedded })
            }
            PageEvent::FolderConfirm { chooser, count, origin, .. } => self.folder_confirm(w, t, page, chooser, count, &origin),
            PageEvent::ContextMenu { frame, info, .. } => {
                if !active {
                    return;
                }
                let tb = &self.windows[w].tabs[t];
                let (engine, _) = self.s.profile.settings.engine();
                let items = cmd::page_menu(&info, frame, tb.can_back(), tb.can_forward(), &engine, incog);
                let win = &mut self.windows[w];
                let c = win.layout.content;
                let (x, y) = (c.x + info.x as f32 / win.scale, c.y + info.y as f32 / win.scale);
                win.overlay = Some(Overlay::Menu(window::Menu { kind: window::MenuKind::Page, items, x, y, selected: None }));
                win.redraw();
            }
            PageEvent::LoadState { state, progress, .. } => {
                // Documento nuevo: la lista de sugerencias del anterior ya no vale.
                if state == rsm_protocol::LoadState::Started && self.s.autofill.suggest.as_ref().is_some_and(|x| x.tab == self.windows[w].tabs[t].id) {
                    self.s.autofill.close_suggest();
                    self.windows[w].redraw();
                }
                let tb = &mut self.windows[w].tabs[t];
                tb.progress = progress;
                let done = matches!(state, rsm_protocol::LoadState::Complete | rsm_protocol::LoadState::Failed);
                if done && tb.nav.as_ref().is_none_or(|n| n.doc.is_some()) {
                    tb.loading = false;
                }
                self.windows[w].damage_strip();
            }
            PageEvent::FindResult { find_id, matches, active: a, .. } => {
                let tb = &mut self.windows[w].tabs[t];
                if find_id == tb.find_id {
                    tb.find_result = (a, matches);
                    self.windows[w].redraw();
                }
            }
            PageEvent::Permission { request, kind, origin, .. } => {
                self.permission_request(w, t, tab::PermissionPrompt { page, request, kind, origin, capture: None })
            }
            PageEvent::CapturePermission { token, origin, .. } => {
                // La pregunta se identifica por los 32 bits bajos de la peticion.
                let (request, kind, capture) = (token as u32, rsm_protocol::PermissionKind::Microphone, Some(token));
                self.permission_request(w, t, tab::PermissionPrompt { page, request, kind, origin, capture });
            }
            PageEvent::CaptureIndicator { token: Some(token), .. } => self.capture_indicator(w, t, page, token),
            // Se ve que ya no queda nada en `tick_recording`.
            PageEvent::CaptureIndicator { token: None, .. } => {}
            PageEvent::StorageAccess { frame, request, origin, .. } => {
                // Con un dialogo de la pagina abierto se deniega.
                if self.windows[w].tabs[t].dialog.is_some() {
                    self.s.procs.storage_access_reply(frame, request, None);
                } else {
                    let kind = rsm_protocol::PermissionKind::StorageAccess;
                    self.permission_request(w, t, tab::PermissionPrompt { page: frame, request, kind, origin, capture: None });
                }
            }
            PageEvent::Clipboard { data, reply, .. } => self.page_copies(w, t, data, reply),
            PageEvent::SameDocument { url, replace, key, id, state, history_state, .. } => {
                let state = crate::history::EntryState { key, id, state, history_state, ..Default::default() };
                self.windows[w].tabs[t].commit_same_document(url, replace, state);
                self.windows[w].damage_strip();
            }
            PageEvent::HistoryTraverse { key, .. } => {
                let tab = &self.windows[w].tabs[t];
                if let (Some(at), Some(to)) = (tab.index, tab.entry_with_key(&key)) {
                    self.go_history(w, t, to as i32 - at as i32, false);
                }
            }
            PageEvent::HistoryTraverseCanceled { key, .. } => {
                if let Some(url) = self.windows[w].tabs[t].cancel_traversal(&key) {
                    self.s.procs.restore_canceled(page, &url);
                    self.windows[w].redraw();
                }
            }
            PageEvent::NavigationState { state, .. } => self.windows[w].tabs[t].hold_navigation_state(state),
            // Solo lo que pidio una pagina y aun no ha llegado.
            PageEvent::StopNavigation { .. } => {
                if self.windows[w].tabs[t].nav.as_ref().is_some_and(|n| n.from_page && n.doc.is_none()) {
                    self.cancel_nav(w, t);
                    self.windows[w].tabs[t].loading = false;
                    self.windows[w].redraw();
                }
            }
            PageEvent::Scrolled { x, y, .. } => self.windows[w].tabs[t].note_scroll(page, (x, y)),
            PageEvent::Form { state, .. } => self.windows[w].tabs[t].note_forms(page, *state),
            PageEvent::FrameForm { doc, frame, fresh, .. } => self.windows[w].tabs[t].note_frame_form((page, doc), *frame, fresh),
            PageEvent::TextInput { editable, caret, .. } => {
                if active {
                    let win = &self.windows[w];
                    win.win.set_ime_allowed(editable);
                    if editable {
                        let (cx, cy, _, _) = win.layout.content_px;
                        win.win.set_ime_cursor_area(rsm_sys::window::Rect::new(caret.x + cx, caret.y + cy, caret.width, caret.height));
                    }
                }
            }
            PageEvent::HistoryGo { delta, .. } => self.go_history(w, t, delta, false),
            PageEvent::Reload { .. } => self.reload(w, t, false),
            PageEvent::Download { url, .. } => self.download_url(w, url),
            PageEvent::Frozen { .. } => {}
            PageEvent::BeforeUnload { ask, frame, .. } => self.on_before_unload(el, w, t, ask, frame),
            PageEvent::Unresponsive { hung, .. } => {
                if hung {
                    self.s.counts.hangs.set(self.s.counts.hangs.get() + 1);
                }
                self.windows[w].tabs[t].hung = hung;
                self.windows[w].redraw();
            }
            PageEvent::AutofillFocus { frame, doc, field, origin, .. } => self.autofill_focus(w, t, frame, doc, field, origin),
            PageEvent::FormSubmitted { origin, form, incognito, .. } => self.form_submitted(w, t, origin, form, incognito),
            PageEvent::Gone { reason, .. } => {
                let tb = &mut self.windows[w].tabs[t];
                tb.page = None;
                tb.loading = false;
                tb.hung = false;
                tb.dialog = None;
                tb.drop_permissions();
                tb.nav = None;
                tb.view = View::Error(ErrorKind::Crashed(reason));
                self.windows[w].redraw();
                self.leave_gone(el, w, t);
            }
        }
    }

    // --------------------------------------------------------------------------------------
    // Ordenes
    // --------------------------------------------------------------------------------------

    pub fn exec(&mut self, el: &EventLoop, w: usize, c: Cmd) {
        // Ir a otra pagina desde la interfaz: lo que se descargo con la ultima pulsacion ya no cuenta.
        if matches!(c, Cmd::Go(_, false) | Cmd::OpenUrl(_) | Cmd::Home | Cmd::Back | Cmd::Forward | Cmd::Reload | Cmd::HardReload) {
            self.windows[w].tab_mut().download_click = None;
        }
        if w >= self.windows.len() {
            return;
        }
        if self.leave_first(el, w, &c) {
            return;
        }
        let active = self.windows[w].active;
        let incog = self.windows[w].incognito;
        let page = self.windows[w].tab().page;
        match c {
            Cmd::NewTab => {
                let n = self.windows[w].tabs.len();
                let t = self.new_tab(w, n, true);
                self.navigate_internal(w, t, Internal::NewTab, Transition::Typed);
                self.windows[w].focus_omnibox(Some(String::new()));
            }
            Cmd::NewWindow => {
                self.launch(el, false, Vec::new());
            }
            Cmd::NewIncognito => {
                self.open_window(el, true, Vec::new());
            }
            Cmd::StopCapture => self.stop_capture(w),
            Cmd::BlockCapture => self.block_capture(w),
            Cmd::MuteTab(i) => {
                if let Some(tb) = self.windows[w].tabs.get_mut(i) {
                    tb.muted = !tb.muted;
                    if let Some(p) = tb.page {
                        self.s.procs.set_tab_muted(p, tb.muted);
                    }
                    self.windows[w].damage_strip();
                }
            }
            Cmd::CloseTab(i) => self.close_tab(w, i.unwrap_or(active)),
            Cmd::ReopenClosed => {
                if let Some(pos) = self.s.closed.iter().rposition(|c| c.incognito == incog) {
                    let ct = self.s.closed.remove(pos);
                    let n = self.windows[w].tabs.len();
                    let t = self.new_tab(w, n, true);
                    if let Ok(u) = Url::parse(&ct.url) {
                        self.reopen(w, t, u, ct.post);
                    }
                }
            }
            Cmd::SelectTab(i) => {
                if i != active || self.windows[w].tabs.len() == 1 {
                    self.activate_tab(w, i);
                }
            }
            Cmd::NextTab => {
                let n = self.windows[w].tabs.len();
                self.activate_tab(w, (active + 1) % n);
            }
            Cmd::PrevTab => {
                let n = self.windows[w].tabs.len();
                self.activate_tab(w, (active + n - 1) % n);
            }
            Cmd::LastTab => {
                let n = self.windows[w].tabs.len();
                self.activate_tab(w, n - 1);
            }
            Cmd::MoveTab(from, to) => self.move_tab(w, from, to),
            Cmd::MoveActive(d) => {
                let to = (active as i64 + d as i64).clamp(0, self.windows[w].tabs.len() as i64 - 1) as usize;
                self.move_tab(w, active, to);
            }
            Cmd::Back => self.go_history(w, active, -1, true),
            Cmd::Forward => self.go_history(w, active, 1, true),
            Cmd::GoToEntry(j, key) => self.go_to_entry(w, active, j, &key),
            Cmd::Reload => self.reload(w, active, false),
            Cmd::HardReload => self.reload(w, active, true),
            Cmd::Stop => {
                self.cancel_nav(w, active);
                if let Some(p) = page {
                    self.s.procs.stop(p);
                }
                self.windows[w].tab_mut().loading = false;
                self.windows[w].redraw();
            }
            Cmd::Home => self.navigate_internal(w, active, Internal::NewTab, Transition::Typed),
            Cmd::RetrySettings => self.reread_profile(true),
            Cmd::Go(text, new_tab) => {
                let t = if new_tab { self.new_tab(w, active + 1, true) } else { active };
                self.go(w, t, &text);
            }
            Cmd::OpenUrl(u) => {
                if let Ok(url) = Url::parse(&u) {
                    self.navigate(w, active, url, Transition::Typed, None);
                }
            }
            Cmd::OpenInNewTab(u, fg) => {
                if let Ok(url) = Url::parse(&u) {
                    let t = self.new_tab(w, active + 1, fg);
                    self.navigate(w, t, url, Transition::Link, None);
                }
            }
            Cmd::OpenInNewWindow(u, inc) => {
                self.open_window(el, inc, vec![u]);
            }
            Cmd::Search(q) => {
                let url = self.s.profile.settings.search_url(&q);
                if let Ok(u) = Url::parse(&url) {
                    let t = self.new_tab(w, active + 1, true);
                    self.navigate(w, t, u, Transition::Typed, None);
                }
            }
            Cmd::ToggleBookmark => {
                let tb = self.windows[w].tab();
                let Some(u) = tb.url().map(|u| u.as_str().to_string()) else { return };
                let title = tb.title();
                let added = self.s.profile.toggle_bookmark(&u, &title);
                let win = &mut self.windows[w];
                win.overlay = if added { Some(Overlay::BookmarkAdded(true)) } else { None };
                for win in &mut self.windows {
                    win.redraw();
                }
            }
            Cmd::ToggleBookmarksBar => self.setting(SettingChange::BookmarksBar(!self.s.profile.settings.show_bookmarks_bar)),
            Cmd::Show(i) => {
                if let Some(pos) = self.windows[w].tabs.iter().position(|t| t.is_internal() == Some(i)) {
                    self.activate_tab(w, pos);
                } else if self.windows[w].tab().is_internal() == Some(Internal::NewTab)
                    || matches!(i, Internal::ClearData) && self.windows[w].tab().is_internal().is_some()
                {
                    self.navigate_internal(w, active, i, Transition::Typed);
                } else {
                    let t = self.new_tab(w, active + 1, true);
                    self.navigate_internal(w, t, i, Transition::Typed);
                }
            }
            Cmd::Find { text, forward, next } => {
                let win = &mut self.windows[w];
                let text = if text.is_empty() { win.find.edit.text.clone() } else { text };
                if !next && (!win.find.open || win.focus != Focus::Find) {
                    win.open_find();
                    if text.is_empty() {
                        return;
                    }
                }
                if !win.find.open {
                    win.open_find();
                }
                if let Some(p) = page {
                    let tb = win.tab_mut();
                    if !next || text.is_empty() {
                        tb.find_id += 1;
                    }
                    if text.is_empty() {
                        tb.find_result = (0, 0);
                        self.s.procs.stop_find(p, StopFindAction::Clear);
                    } else {
                        let id = tb.find_id;
                        self.s.procs.find(p, id, &text, forward, false, next);
                    }
                }
                self.windows[w].redraw();
            }
            Cmd::StopFind => {
                self.windows[w].close_find();
                self.windows[w].tab_mut().find_result = (0, 0);
                if let Some(p) = page {
                    self.s.procs.stop_find(p, StopFindAction::KeepSelection);
                }
            }
            Cmd::ZoomIn | Cmd::ZoomOut | Cmd::ZoomReset => {
                let tb = self.windows[w].tab_mut();
                let z = tb.zoom;
                let nz = match c {
                    Cmd::ZoomIn => ZOOM_LEVELS.iter().copied().find(|&l| l > z + 0.001).unwrap_or(5.0),
                    Cmd::ZoomOut => ZOOM_LEVELS.iter().rev().copied().find(|&l| l < z - 0.001).unwrap_or(0.25),
                    _ => 1.0,
                };
                tb.zoom = nz;
                let host = tb.url().and_then(|u| u.host_str().map(str::to_string)).unwrap_or_default();
                if let Some(p) = page {
                    self.s.procs.set_zoom(p, nz);
                }
                if !host.is_empty() {
                    if incog {
                        self.s.incog_zoom.insert(host.clone(), nz);
                    } else {
                        self.s.profile.settings.set_zoom(&host, nz);
                        self.s.profile.dirty_settings = true;
                        // Lo cambiado fuera de incognito vale tambien dentro.
                        self.s.incog_zoom.remove(&host);
                    }
                }
                // Mismo servidor en otras pestanas. Lo de incognito no pasa a las normales.
                for win in self.windows.iter_mut().filter(|o| !incog || o.incognito) {
                    for tb in &mut win.tabs {
                        if tb.url().and_then(|u| u.host_str()) == Some(host.as_str()) && !host.is_empty() {
                            tb.zoom = nz;
                            if let Some(p) = tb.page {
                                self.s.procs.set_zoom(p, nz);
                            }
                        }
                    }
                    win.redraw();
                }
            }
            Cmd::Fullscreen => self.toggle_fullscreen(w),
            Cmd::ExitPageFullscreen => self.leave_page_fullscreen(w),
            Cmd::ReleasePointer => self.release_pointer(w),
            Cmd::EscapePointer => self.escape_pointer(w),
            // Pasa antes por `leave_first`, que pregunta a las pestanas.
            Cmd::Exit => self.quit_now(),
            Cmd::CloseWindow => {
                self.close_window(w);
                if self.windows.is_empty() {
                    self.exiting = true;
                }
            }
            Cmd::Edit(e) => {
                if let Some(p) = page {
                    self.s.procs.edit(p, e, None);
                }
            }
            Cmd::MediaMenu(frame, action) => self.s.procs.media_menu(frame, action),
            Cmd::Paste => {
                if let Some(p) = page {
                    let contents = self.s.page_clipboard.read(true);
                    self.s.procs.edit(p, EditCommand::Paste, contents);
                }
            }
            Cmd::PageInput(ev) => {
                if let Some(p) = page {
                    // Lo que cuenta como gesto del usuario (como en el proceso navegador).
                    if matches!(
                        ev,
                        rsm_protocol::InputEvent::MouseDown { .. }
                            | rsm_protocol::InputEvent::Key { pressed: true, .. }
                            | rsm_protocol::InputEvent::Text { .. }
                    ) {
                        let tb = self.windows[w].tab_mut();
                        tb.input_seq = tb.input_seq.wrapping_add(1);
                        // Con el gesto pueden volver a contar entradas: atras deja de estar apagado.
                        if activates(&ev) {
                            let before = (tb.can_back(), tb.can_forward());
                            tb.user_activates();
                            if before != (tb.can_back(), tb.can_forward()) {
                                self.windows[w].damage_strip();
                            }
                        }
                    }
                    // Que atienda solo se vigila en la ventana que esta en primer plano.
                    self.s.procs.set_window_focused(p, self.windows[w].focused);
                    self.s.procs.input(p, ev);
                }
            }
            Cmd::CopyText(t) => {
                self.s.page_clipboard.write(rsm_sys::window::clipboard::Contents { text: Some(t), ..Default::default() });
            }
            Cmd::PinTab(i) => {
                let win = &mut self.windows[w];
                if let Some(tb) = win.tabs.get_mut(i) {
                    tb.pinned = !tb.pinned;
                    let tab = win.tabs.remove(i);
                    // Al final de las fijadas (o al principio de las demas).
                    let at = win.tabs.iter().filter(|t| t.pinned).count();
                    win.tabs.insert(at.min(win.tabs.len()), tab);
                    if win.active == i {
                        win.active = at.min(win.tabs.len() - 1);
                    }
                    win.redraw();
                }
            }
            Cmd::DuplicateTab(i) => {
                if self.windows[w].tabs.get(i).is_some_and(|t| t.url().is_some()) {
                    let t = self.new_tab(w, i + 1, true);
                    // La copia queda despues del original, que no se mueve.
                    let (before, copy) = self.windows[w].tabs.split_at_mut(t);
                    copy[0].duplicate_from(&before[i]);
                    self.load_copy(w, t);
                }
            }
            Cmd::ReloadTab(i) => self.reload(w, i, false),
            Cmd::CloseOthers(i) => {
                let ids: Vec<u64> = self.windows[w].tabs.iter().enumerate().filter(|(j, t)| *j != i && !t.pinned).map(|(_, t)| t.id).collect();
                for id in ids {
                    if let Some((wi, ti)) = self.find_tab(id) {
                        self.close_tab(wi, ti);
                    }
                }
            }
            Cmd::CloseRight(i) => {
                let ids: Vec<u64> = self.windows[w].tabs.iter().skip(i + 1).map(|t| t.id).collect();
                for id in ids {
                    if let Some((wi, ti)) = self.find_tab(id) {
                        self.close_tab(wi, ti);
                    }
                }
            }
            Cmd::NewTabRight(i) => {
                let t = self.new_tab(w, i + 1, true);
                self.navigate_internal(w, t, Internal::NewTab, Transition::Typed);
                self.windows[w].focus_omnibox(Some(String::new()));
            }
            Cmd::DialogReply { accepted, .. } if self.windows[w].tab().dialog.as_ref().is_some_and(|d| d.kind == rsm_protocol::DialogKind::BeforeUnload) => {
                self.windows[w].tab_mut().dialog = None;
                self.leave_reply(el, w, active, accepted);
            }
            Cmd::DialogReply { accepted, text } => self.dialog_answered(w, accepted, text),
            // Sin otra pregunta de permiso en pantalla, la respuesta es para la de descargas.
            Cmd::PermissionReply(g) if self.windows[w].tab().permission.is_none() && self.windows[w].tab().download_prompt.is_some() => {
                self.download_prompt_reply(w, g)
            }
            Cmd::PermissionReply(g) => self.answer_permission(w, g),
            Cmd::DownloadsReply(allow) => self.download_prompt_reply(w, allow),
            Cmd::QuestionDismiss => self.dismiss_question(w),
            Cmd::KillHung => {
                if let Some(p) = page {
                    let mut evs = Vec::new();
                    self.s.procs.kill_page_renderer(p, GoneReason::UserKilled, &mut evs);
                    for e in evs {
                        self.on_page_event(el, e);
                    }
                }
            }
            Cmd::WaitHung => {
                self.windows[w].tab_mut().hung = false;
                self.windows[w].redraw();
                if let Some(p) = page {
                    let mut evs = Vec::new();
                    self.s.procs.keep_waiting(p, &mut evs);
                    for e in evs {
                        self.on_page_event(el, e);
                    }
                }
            }
            Cmd::Page(a) => self.page_action(el, w, a),
            Cmd::RemoveHistory(u) => {
                self.s.profile.remove_history(&u);
                self.forget_tab_url(&u);
                self.windows[w].redraw();
            }
            Cmd::ClearSiteData => {
                let tb = self.windows[w].tab();
                if let Some(u) = tb.url() {
                    let host = u.host_str().unwrap_or("").to_string();
                    let origin = u.origin().serialize();
                    let own = (rsm_url::Site::from_url(u).serialize(), origin.clone());
                    let ctx = self.s.ctx(incog);
                    let site = rsm_net::ClearFilter::site(&host);
                    clear_cookies(&ctx.client, &site);
                    ctx.client.cache().clear_matching(&site);
                    ctx.storage.clear_host(&host);
                    self.forget_tab_data(incog, &host);
                    // Las paginas congeladas y las respuestas y envios guardados tambien son suyos.
                    self.evict_all_bfcache();
                    self.drop_saved_of(incog, &site);
                    self.s.procs.drop_frame_forms(incog, |u| u.host_str().is_some_and(|h| site.site_matches(h)));
                    self.s.procs.idb.clear(incog, |p, o, _| crate::idb::host_of(p) == host || crate::idb::host_of(o) == host);
                    let h = host.clone();
                    self.s.procs.cache.clear(incog, move |p, o, _| crate::idb::host_of(p) == h || crate::idb::host_of(o) == h);
                    self.s.procs.clear_service_workers(incog, |p, o| crate::idb::host_of(p) == host || crate::idb::host_of(o) == host);
                    self.s.procs.forget_origin(incog, own);
                    self.forget_site_permissions(incog, &origin);
                }
            }
            Cmd::ResetPermissions => {
                if let Some(u) = self.windows[w].tab().url() {
                    let origin = u.origin().serialize();
                    self.forget_site_permissions(incog, &origin);
                }
            }
            Cmd::ToggleSiteScripts => {
                let active = self.windows[w].active;
                if let Some(u) = self.windows[w].tab().url().filter(|u| matches!(u.scheme(), "http" | "https")) {
                    self.s.profile.dirty_settings |= self.s.procs.scripts.toggle_site(&mut self.s.profile.settings.permissions, u, incog);
                    // El cambio vale para el documento siguiente: se recarga este.
                    self.reload(w, active, false);
                }
            }
            Cmd::ToggleThirdPartyCookies => {
                let active = self.windows[w].active;
                if let Some(u) = self.windows[w].tab().url().filter(|u| matches!(u.scheme(), "http" | "https")) {
                    let site = rsm_url::Site::from_url(u);
                    let jar = self.s.ctx(incog).client.cookies();
                    let allow = !jar.third_party_allowed(&site);
                    jar.allow_third_party(&site, allow);
                    if !incog {
                        crate::host::storage_access::remember_exception(&mut self.s.profile.settings.permissions, &site, allow);
                        self.s.profile.dirty_settings = true;
                    }
                    // Los marcos y recursos ya cargados lo hicieron sin ella: se recarga.
                    self.reload(w, active, false);
                }
            }
            Cmd::SiteCookieRule(rule) => self.toggle_site_rule(w, rule),
            Cmd::Autofill(i) => self.autofill_pick(el, w, i),
            Cmd::PasswordBubble(a) => self.password_bubble(w, a),
            Cmd::OpenPopup => {
                if let Some((u, sandbox)) = self.windows[w].tab_mut().opener_popup_blocked.take() {
                    let t = self.new_tab(w, active + 1, true);
                    self.s.procs.sandbox_tab(self.windows[w].tabs[t].id, sandbox);
                    self.navigate(w, t, u, Transition::Link, None);
                }
            }
        }
    }

    fn move_tab(&mut self, w: usize, from: usize, to: usize) {
        let win = &mut self.windows[w];
        if from >= win.tabs.len() || to >= win.tabs.len() || from == to || win.tabs[from].pinned != win.tabs[to].pinned {
            return;
        }
        let t = win.tabs.remove(from);
        win.tabs.insert(to, t);
        if win.active == from {
            win.active = to;
        }
        win.redraw();
    }

    fn setting(&mut self, c: SettingChange) {
        let st = &mut self.s.profile.settings;
        let mut theme = false;
        match c {
            SettingChange::Theme(v) => {
                st.theme = v;
                theme = true;
            }
            SettingChange::BookmarksBar(v) => st.show_bookmarks_bar = v,
            SettingChange::HomeButton(v) => st.show_home_button = v,
            SettingChange::Engine(v) => st.search_engine = v,
            SettingChange::Startup(v) => {
                st.startup = v;
                // Al dejar de «continuar», las cookies de sesion salen del disco ya.
                let client = &self.s.normal.client;
                client.cookies().set_keep_session(v == crate::profile::STARTUP_CONTINUE);
                let _ = client.flush();
                if self.windows.iter().any(|w| !w.incognito) {
                    self.save_tab_data();
                }
            }
            SettingChange::FormText(v) => {
                self.s.profile.set_keep_form_text(v);
                // Al volver a encenderlo, lo que hay ahora se escribe en la siguiente vuelta.
                self.written.forget_forms();
                if self.windows.iter().any(|w| !w.incognito) {
                    self.save_tab_data();
                }
            }
            SettingChange::AskDownload(v) => st.ask_download_location = v,
            SettingChange::OpenPdf(v) => self.s.procs.set_pdf_viewer(&mut st.permissions, v),
            SettingChange::Javascript(v) => self.s.procs.scripts.set_enabled(&mut st.permissions, v),
            SettingChange::Webm(v) => {
                crate::host::scripts::set_webm_allowed(&mut st.permissions, v);
                self.s.procs.media.set_extensions(v);
            }
            SettingChange::Gpu(v) => {
                crate::host::scripts::set_gpu_enabled(&mut st.permissions, v);
                self.s.procs.gpu.set_enabled(v);
            }
            SettingChange::Language(v) => crate::locale::set_ui_language(&mut st.permissions, v),
            SettingChange::ClearOnExit(on) => self.set_clear_on_exit(on),
            SettingChange::ThirdPartyCookies(v) => {
                use crate::host::storage_access as sa;
                sa::set_third_party_setting(&mut st.permissions, v);
                sa::apply_third_party(&st.permissions, self.s.normal.client.cookies(), false);
                if let Some(incog) = &self.s.incog {
                    sa::apply_third_party(&st.permissions, incog.client.cookies(), true);
                }
            }
        }
        self.s.profile.dirty_settings = true;
        if theme {
            self.apply_theme(None);
        }
        for w in &mut self.windows {
            w.redraw();
        }
    }

    fn page_action(&mut self, el: &EventLoop, w: usize, a: PageAction) {
        let active = self.windows[w].active;
        let incog = self.windows[w].incognito;
        match a {
            PageAction::Open(u) => {
                if let Ok(url) = Url::parse(&u) {
                    self.navigate(w, active, url, Transition::Link, None);
                }
            }
            PageAction::OpenNewTab(u) => self.exec(el, w, Cmd::OpenInNewTab(u, false)),
            PageAction::RemoveHistory(u) => self.exec(el, w, Cmd::RemoveHistory(u)),
            PageAction::RemoveBookmark(u) => {
                self.s.profile.remove_bookmark(&u);
                for win in &mut self.windows {
                    win.redraw();
                }
            }
            PageAction::Setting(c) => self.setting(c),
            PageAction::Reload => self.reload(w, active, false),
            PageAction::Back => {
                if self.windows[w].tab().can_back() {
                    self.go_history(w, active, -1, true);
                } else {
                    self.navigate_internal(w, active, Internal::NewTab, Transition::Typed);
                }
            }
            PageAction::ContinueHttp => {
                if let Some(u) = self.windows[w].tab().url().cloned() {
                    if let Some(h) = u.host_str() {
                        self.s.ctx(incog).client.allow_http(h);
                    }
                    let mut r = Request::navigate(u.clone());
                    r.allow_http_fallback = true;
                    self.navigate(w, active, u, Transition::Reload, Some(r));
                }
            }
            PageAction::DoClear => {
                let ui = &self.windows[w].page_ui;
                let (range, flags) = (ui.clear_range, ui.clear_flags);
                self.clear_data(incog, range, flags);
                self.go_history(w, active, -1, true);
            }
            PageAction::CancelDownload(id) => {
                if let Some(d) = self.s.downloads.iter_mut().find(|d| d.id == id) {
                    if let Some(c) = d.cancel.take() {
                        c.cancel();
                    }
                    d.rec.state = profile::DL_CANCELLED;
                    // Una interrumpida ya no tiene hilo que borre su temporal.
                    d.remove_partial();
                }
                self.start_queued_downloads();
                self.windows[w].redraw();
            }
            PageAction::ResumeDownload(id) => self.resume_download(id),
            PageAction::ChooseDownloadDir => {
                if self.s.test {
                    return;
                }
                let current = self.s.profile.download_dir(self.s.custom_profile);
                let start = current.is_dir().then_some(current.as_path());
                if let Ok(Some(dir)) = rsm_sys::window::dialog::pick_folder(Some(&self.windows[w].win), s::CHOOSE_DOWNLOAD_DIR, start) {
                    self.s.profile.settings.download_dir = dir.display().to_string();
                    self.s.profile.dirty_settings = true;
                    self.windows[w].redraw();
                }
            }
            PageAction::ClearDownloads => {
                for d in self.s.downloads.iter_mut().filter(|d| d.incognito == incog && d.rec.state != profile::DL_IN_PROGRESS) {
                    d.remove_partial();
                }
                self.s.downloads.retain(|d| d.incognito != incog || d.rec.state == profile::DL_IN_PROGRESS);
                if !incog {
                    self.s.profile.forget_downloads(0);
                }
                self.windows[w].redraw();
            }
            PageAction::CopyText(t) => self.exec(el, w, Cmd::CopyText(t)),
            PageAction::RemoveCookieSetting(key) => {
                use crate::host::storage_access as sa;
                let jar = self.s.ctx(incog).client.cookies();
                if let Some(site) = key.strip_prefix(sa::EXCEPTION_PREFIX).and_then(sa::parse_site) {
                    jar.allow_third_party(&site, false);
                } else if let Some(host) = key.strip_prefix(sa::RULE_PREFIX) {
                    jar.set_site_rule(host, None);
                    // Las paginas congeladas guardan copias de cookies y almacenamiento.
                    self.evict_all_bfcache();
                } else if let Some((e, t)) =
                    key.strip_prefix(sa::ACCESS_PREFIX).and_then(|k| k.split_once(' ')).and_then(|(e, t)| Some((sa::parse_site(e)?, sa::parse_site(t)?)))
                {
                    jar.set_storage_access(&e, &t, None);
                }
                if !incog {
                    self.s.profile.remove_permissions(&key);
                }
                self.sync_permissions();
                for win in &mut self.windows {
                    win.redraw();
                }
            }
            PageAction::Pw(a) => self.password_action(w, a),
            PageAction::AddSiteRule(rule) => {
                if let Some(host) = rsm_net::cookies::rule_host(&self.windows[w].page_ui.site.text) {
                    self.windows[w].page_ui.site = Default::default();
                    self.set_site_rule(incog, &host, Some(rule));
                }
            }
            PageAction::FocusOmnibox | PageAction::FocusSearch | PageAction::ToggleAdvanced | PageAction::ClearRange(_) | PageAction::ClearFlag(_) => {}
        }
    }

    /// Borra datos de navegacion del perfil (o de la sesion de incognito).
    pub fn clear_data(&mut self, incognito: bool, range: u8, flags: u8) {
        let secs: i64 = match range {
            0 => 3600,
            1 => 86_400,
            2 => 7 * 86_400,
            3 => 28 * 86_400,
            _ => i64::MAX / 2,
        };
        let since = profile::now().saturating_sub(secs);
        // Las paginas congeladas guardan copias de cookies y almacenamiento.
        self.evict_all_bfcache();
        self.drop_saved(incognito);
        if flags & 3 != 0 {
            self.s.procs.drop_frame_forms(incognito, |_| true);
        }
        if flags & 1 != 0 && !incognito {
            self.s.profile.clear_history_since(since);
            self.s.closed.retain(|c| c.incognito);
            self.forget_tab_history(since);
        }
        let ctx = self.s.ctx(incognito).clone();
        let filter = rsm_net::ClearFilter::since(since);
        if flags & 2 != 0 {
            // Cookies y HSTS por la fecha en que se crearon o se vieron.
            clear_cookies(&ctx.client, &filter);
            ctx.client.cookies().clear_blocked_log();
            ctx.client.hsts().clear_matching(&filter);
            // `localStorage` no guarda fechas: se borra entero. IndexedDB, por el ultimo cambio de
            // cada origen.
            ctx.storage.clear();
            self.clear_tab_data(incognito);
            self.s.procs.idb.clear(incognito, |_, _, modified| modified >= since);
            self.s.procs.cache.clear(incognito, move |_, _, modified| modified >= since);
            self.s.procs.clear_service_workers_since(incognito, since);
            self.s.procs.forget_retired(incognito);
            if incognito {
                self.s.procs.new_private_capture_key();
            } else {
                self.s.procs.scripts.clear_visited();
                // Los identificadores de camaras y microfonos cambian, como las cookies.
                if let Some(key) = crate::capture::new_key(self.s.profile.dir.as_deref()) {
                    self.s.procs.set_capture_key(key);
                }
            }
        }
        if flags & 16 != 0 {
            if incognito {
                self.s.incog_permissions = Default::default();
            }
            // Ajustes de sitios: permisos, excepciones de cookies de terceros y decisiones de
            // acceso al almacenamiento. No guardan fechas: se borran enteros.
            ctx.client.cookies().clear_third_party_exceptions();
            ctx.client.cookies().clear_storage_access();
            ctx.client.cookies().clear_site_rules();
            if !incognito {
                // La preferencia de JavaScript es un ajuste, no un dato de navegacion.
                self.s.profile.reset_site_settings(crate::host::scripts::ScriptPolicy::reset_site_settings);
            }
            self.sync_permissions();
        }
        if flags & 4 != 0 {
            ctx.client.cache().clear_matching(&filter);
        }
        // Lo escrito en formularios sale del disco tambien sin ventanas que lo vuelvan a escribir.
        if flags & 3 != 0 && !incognito {
            self.s.profile.forget_session_forms();
            self.written.forget_forms();
        }
        if flags & 8 != 0 {
            self.s.downloads.retain(|d| d.incognito != incognito || d.rec.state == profile::DL_IN_PROGRESS || d.rec.started < since);
            if !incognito {
                self.s.profile.forget_downloads(since);
            }
        }
        let _ = ctx.client.flush();
        self.save();
    }
}

pub fn frame_options(t: &crate::ui::theme::Theme) -> FrameOptions {
    let rgb = |c: rsm_gfx::Color| (u32::from(c.r) << 16) | (u32::from(c.g) << 8) | u32::from(c.b);
    FrameOptions { backdrop: rsm_sys::window::Backdrop::None, dark: Some(t.dark), caption_color: Some(rgb(t.frame)), border_color: Some(rgb(t.frame)) }
}

#[cfg(test)]
mod language_tests {
    use super::*;
    use rsm_strings::Lang;

    /// Como Chrome: `--lang`, despues el ajuste y por ultimo el idioma de la interfaz de Windows.
    #[test]
    fn interface_language_is_chosen_like_chrome() {
        let es = vec!["es-ES".to_string(), "en-US".to_string()];
        let de = vec!["de-DE".to_string()];
        let mut perms = Vec::new();
        assert_eq!(choose_language(None, &perms, &es), Lang::Es);
        assert_eq!(choose_language(None, &perms, &de), Lang::En);
        crate::locale::set_ui_language(&mut perms, crate::locale::UI_LANGUAGE_EN);
        assert_eq!(choose_language(None, &perms, &es), Lang::En);
        assert_eq!(choose_language(Some(Lang::Es), &perms, &de), Lang::Es);
        let o = parse_args(&["--lang=en".to_string()]);
        assert_eq!(o.lang, Some(Lang::En));
        assert_eq!(parse_args(&["--lang=fr".to_string()]).lang, None);
    }
}

/// Si una pulsacion vale como gesto para las entradas del historial. Como en Chrome, no las de
/// sistema (Alt, o algo con Alt: con Alt pulsada se va atras, y eso no puede devolver a una
/// pagina lo que se le quito) ni Escape.
fn activates(ev: &rsm_protocol::InputEvent) -> bool {
    !matches!(ev, rsm_protocol::InputEvent::Key { key, mods, .. } if mods.alt || matches!(*key, 0x12 | 0x1B | 0xA4 | 0xA5))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn alt_and_escape_do_not_count_as_a_gesture_for_history() {
        use rsm_protocol::{InputEvent, Modifiers};
        let key = |key, alt| InputEvent::Key { key, scancode: 0, pressed: true, repeat: false, mods: Modifiers { alt, ..Default::default() } };
        assert!(activates(&key(0x41, false)) && activates(&InputEvent::Text { text: "a".into() }));
        assert!(!activates(&key(0x1B, false)) && !activates(&key(0x12, true)) && !activates(&key(0xA4, false)) && !activates(&key(0x25, true)));
    }

    /// Los renderers reciben las Client Hints que se usan de verdad (las del agente si no se
    /// pidieron otras), no solo las de la opcion.
    #[test]
    fn renderers_get_the_effective_client_hints() {
        let hints = |args: &[&str]| {
            let o = parse_args(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>());
            renderer_launch_env(&o).into_iter().find(|(k, _)| k == crate::identity::ENV_CLIENT_HINTS).map(|(_, v)| v)
        };
        assert_eq!(hints(&[]), None);
        assert_eq!(hints(&["--ua=hibrido"]), Some("rsmium-chromium".into()));
        assert_eq!(hints(&["--client-hints=rsmium"]), Some("rsmium".into()));
        assert_eq!(hints(&["--client-hints=no"]), None);
    }

    /// Borrar las cookies (de un sitio o desde una fecha) olvida tambien lo pedido con `Accept-CH`.
    #[test]
    fn clearing_cookies_forgets_client_hints() {
        use std::io::{Read, Write};
        let l = std::net::TcpListener::bind("127.0.0.1:0").unwrap();
        let port = l.local_addr().unwrap().port();
        let seen = std::sync::Arc::new(std::sync::Mutex::new(Vec::<String>::new()));
        let log = seen.clone();
        std::thread::spawn(move || {
            for s in l.incoming() {
                let Ok(mut s) = s else { break };
                let mut buf = Vec::new();
                let mut b = [0u8; 4096];
                while !buf.windows(4).any(|w| w == b"\r\n\r\n") {
                    match s.read(&mut b) {
                        Ok(0) | Err(_) => break,
                        Ok(n) => buf.extend_from_slice(&b[..n]),
                    }
                }
                log.lock().unwrap().push(String::from_utf8_lossy(&buf).to_ascii_lowercase());
                let _ = s.write_all(b"HTTP/1.1 200 OK\r\nAccept-CH: Sec-CH-UA-Arch\r\nSet-Cookie: id=1\r\nContent-Length: 1\r\nConnection: close\r\n\r\nx");
            }
        });
        let ch = rsm_net::ClientHints {
            brands: "\"B\";v=\"1\"".into(),
            full_version_list: String::new(),
            full_version: String::new(),
            platform_version: String::new(),
        };
        let c = rsm_net::Client::new(rsm_net::Config { client_hints: Some(ch), ..rsm_net::Config::default() }).unwrap();
        c.allow_http("127.0.0.1");
        let url = rsm_url::Url::parse(&format!("http://127.0.0.1:{port}/id")).unwrap();
        let go = || c.fetch(rsm_net::Request::navigate(url.clone())).collect().unwrap();
        let last = || seen.lock().unwrap().last().cloned().unwrap();
        for filter in [rsm_net::ClearFilter::site("127.0.0.1"), rsm_net::ClearFilter::since(0)] {
            go();
            go();
            assert!(last().contains("sec-ch-ua-arch") && last().contains("cookie: id=1"), "{}", last());
            clear_cookies(&c, &filter);
            go();
            assert!(!last().contains("sec-ch-ua-arch") && !last().contains("cookie:"), "{}", last());
            clear_cookies(&c, &rsm_net::ClearFilter::all());
        }
    }
}
