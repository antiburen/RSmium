//! Modo de prueba: un guion inyecta eventos en las propias ventanas (sin tocar el raton ni el
//! teclado del sistema ni quitar el foco) y las captura. De una ventana que presenta por GPU se
//! captura, en el binario de las pruebas (feature `pruebas`), lo ultimo que presento su proceso,
//! leido de su cadena de intercambio (`GpuWindow::read_back`), que no depende
//! de que Windows componga la ventana (con la sesion desconectada no siempre lo hace); de las demas,
//! la ventana (`Window::capture`). El raton real se
//! ignora mientras dura: el puntero de la pagina solo lo mueven `mover` y `clic`.
//!
//! Una orden por linea (`#` comenta). Un paso que agota su espera (cualquiera que espere algo,
//! `capturar` incluido) acaba el guion como fallo, con el paso en `prueba.log` y en la salida de
//! errores, y la aplicacion sale con [`EXIT_WAIT_EXHAUSTED`]; con `quiza` delante del paso
//! (`quiza esperar_dialogo 5`) agotarse es lo esperado: se anota y se sigue. Coordenadas en DIP de
//! la ventana. Los topes por omision (de dos a cinco minutos) solo protegen de una prueba colgada:
//! agotarse es un fallo, asi que ninguno puede quedarse corto en un equipo cargado.
//! `esperar <ms>`, `esperar_carga`, `esperar_gpu [s]` (a que cada ventana presente por GPU o esta
//! no este disponible), `esperar_video_gpu <n> [s]` (a que haya `n`
//! videos decodificandose en el proceso de GPU), `esperar_video_compuesto [s]` (a que la ventana
//! presente por GPU un fotograma de video compuesto debajo de la pagina), `esperar_video_perdido [s]`
//! (a que algun video deje la GPU por la ultima `gpu_matar`), `repetir_hasta_vaciado <js>` (ejecuta
//! `js`, que repite un video acabado, hasta que la GPU deba contestar a su vaciado), `esperar_caida
//! <texto>` (a que una caida anotada de la GPU lo diga), `esperar_gdi [s]` (a que alguna
//! ventana se haya pintado por GDI desde la ultima `gpu_matar`), `esperar_incognito_sin_gpu [s]`
//! (a que el proceso de GPU de incognito se haya cerrado), `esperar_color <rrggbb> <n> [s]` (a que
//! la captura de la ventana tenga al menos `n` pixeles de ese color), `capturar_ventana <archivo.png>`
//! (la ventana tal como la compone Windows, tambien por GPU: no sirve con la sesion desconectada),
//! `esperar_compuesta [s]` (a que Windows componga en la ventana lo que presento la GPU), `esperar_permiso [s] [n]` (a que la pestana pregunte un
//! permiso, o a que tenga `n` preguntas entre la visible y la cola; se contesta con `orden permitir|bloquear`), `tecla <combinacion>` (p. ej. `ctrl+shift+n`, `alt+left`,
//! `f5`, `enter`), `teclear <texto>`, `clic <x> <y> [derecho|central|doble]`, `mover <x> <y>`,
//! `esperar_colgada [s]` y `esperar_respuesta [s]` (a que se avise de que la pestana activa no
//! responde, o a que el aviso se quite), `clic_pregunta permitir|bloquear|silenciar|reintentar` (pulsa ese
//! boton de la pregunta o del dialogo a la vista, que como con el usuario no vale recien
//! aparecido; `tecla <combinacion> repetida` es una tecla mantenida), `esperar_enlace [s]` (a que la
//! pestana activa ensene el enlace bajo el raton), `esperar_dialogo [s] [pestana]` (a que
//! la pagina abra un dialogo, en esa pestana o en la activa), `reloj <ms>`
//! (pinta, para el reloj de las preguntas y denegaciones, y lo adelanta), `rueda <x> <y> <muescas> [ctrl]`, `navegar <texto>`, `ventana <n>`, `capturar <archivo.png>`,
//! `silenciar <pestana>`, `medios <archivo>` (reloj, nivel de audio y procesos de medios),
//! `consola <archivo>` (mensajes de consola de la pagina activa), `js <expresion>` (la evalua en el
//! documento activo y escribe en su consola `[js] resultado` o la excepcion),
//! `portapapeles <texto>` y `portapapeles_ver <archivo>` (el portapapeles en memoria que usan las
//! paginas en este modo; nunca el del sistema),
//! `memoria <archivo>`, `informe <archivo>`, `titulo <archivo>`, `gpu <archivo>` (estado del proceso de GPU y como
//! presenta cada ventana), `gpu_matar` (lo termina como si fallara), `descartar <pestana>`, `cerrar_ventana`, `salir`.
//! `colgar <archivo>` escribe el archivo y deja la interfaz bloqueada;
//! `enfocar` cuenta la ventana como la ultima usada; `orden fijar` fija (o suelta) la pestana activa; `pestanas <archivo>` anota las de cada ventana
//! `esperar_sesion <s> <pestanas>` espera a que la sesion guardada sea esa y `esperar_pestanas`,
//! a que lo sean las ventanas abiertas (de cada pestana la consulta o el host, `^` fijada y `*`
//! activa).
//! Gestor de contrasenas: `autorrelleno <fila>` y `contrasenas <orden>` (ver [`passwords`]); el
//! dialogo de credenciales de Windows nunca se muestra: `contrasenas reautenticar si|no`.
//! El selector de archivos de una pagina nunca se muestra: `elegir [ruta|ruta...]` deja la
//! respuesta del proximo.
//! El dialogo de salida (`beforeunload`) tampoco: lo contesta `salida salir|cancelar` (por
//! defecto, salir), `esperar_salida <n> [s]` espera a que haya habido `n` y `salidas <archivo>`
//! anota cuantos hubo; con `anotar_salidas <archivo>`, cada uno anota al momento una linea con el
//! titulo de su pestana. `orden salir_navegador` sale como el menu (preguntando a las pestanas).
//! `esperar_cache <n> [s]` espera a que la pestana activa tenga `n` paginas
//! congeladas en la cache de ida y vuelta (con la confirmacion de su renderer).
//! `esperar_descargas <n> [s]` espera a que haya habido `n` descargas y ninguna siga en curso
//! (escritas y con su nombre final, o ya fallidas o canceladas) ni espere turno;
//! `esperar_cola <en_curso> <en_cola> [s]`, a que haya justo esas descargas en curso y esperando
//! turno; `esperar_fallidas <n> [s]`, a que haya `n` fallidas; `esperar_retenida [s]` (a que una respuesta espere turno para decidirse, o ya haya una
//! descarga), `esperar_pregunta_descarga [s]`, a que la pestana activa pregunte si deja descargar
//! varios archivos, y `descargas <archivo>` anota cuantas hay en la lista, en curso, completas,
//! fallidas y esperando turno (y, en otra linea cada una, las que fallaron con motivo).
//! `ajustes_cookies <archivo>` anota las excepciones y accesos que la pagina de ajustes de la
//! pestana activa deja quitar, y `quitar_ajuste_cookies <clave>` quita uno como su boton.
//! `regla_cookies <sitio> permitir|bloquear|borrar` usa el campo de los ajustes; `orden
//! permitir_cookies_sitio|bloquear_cookies_sitio|borrar_al_salir_sitio`, los botones de la
//! informacion del sitio; `orden terceros_incognito|terceros_permitir`, el ajuste de cookies de
//! terceros, y `orden borrar_al_cerrar|no_borrar_al_cerrar`, el de borrar al cerrar. `orden
//! matar_pagina` termina el renderer de la pagina activa, `guardar` deja en disco lo de la sesion
//! `esperar_aviso [s]` espera a que un renderer diga que esta parado esperando al navegador y
//! `esperar_retirados [s]`, a que los que se retiran hayan enviado todo lo suyo.
//! `pantalla <archivo>` anota si una pagina ocupa la ventana, su origen y si se ve el aviso.
//! Ventana flotante de un video: `flotante <archivo>` la describe, `flotante_clic
//! cerrar|volver|play` pulsa un boton suyo, `flotante_tamano <ancho> <alto>` la redimensiona y
//! `flotante_capturar <archivo.png>` la captura; `esperar_flotante_cuadros <n>` espera a que
//! le lleguen `n` fotogramas mas, y `esperar_flotante_fin` a que ya no haya ventana.
//! Panel multimedia de Windows (en las pruebas no se toca el del sistema): `panel_medios
//! <archivo>` anota lo que ensenaria, `esperar_panel <texto>` espera a que esa linea lo contenga
//! y `boton_medios play|pause|stop|siguiente|anterior|ir:<ms>` pulsa un boton suyo.

use crate::app::App;
use crate::app::cmd::{Cmd, MenuItem, PageAction, SettingChange};
use crate::app::window::{BrowserWindow, Hit, Overlay};
use crate::host::gpu::GpuWindow;
use rsm_net::cookies::SiteRule;
use rsm_protocol::PermissionKind;
use rsm_sys::window::{EventLoop, HitArea, Image, KeyEvent, Modifiers, MouseButton, WindowEvent, vk};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};

/// Con lo que sale la aplicacion si un paso del guion agoto su espera sin `quiza`.
pub const EXIT_WAIT_EXHAUSTED: i32 = 4;

/// Registro de red de diagnostico: solo existe en modo de prueba y con `--registro-red=`.
/// Sin las dos cosas no se crea ningun archivo ni se guarda nada en memoria.
pub fn net_log(opts: &crate::app::Options) -> Option<std::sync::Arc<rsm_host::netlog::NetLog>> {
    let path = opts.net_log.as_ref()?;
    opts.test_script.as_ref()?;
    match rsm_host::netlog::NetLog::create(path) {
        Ok(l) => Some(l),
        Err(e) => {
            eprintln!("registro de red {}: {e}", path.display());
            None
        }
    }
}

pub struct Runner {
    lines: Vec<String>,
    pc: usize,
    /// El paso en curso lleva `quiza`: agotar su espera no es un fallo.
    may_expire: bool,
    /// Un paso agoto su espera sin `quiza`: el guion acabo como fallo.
    exhausted: bool,
    wait_until: Option<Instant>,
    wait_load: Option<Instant>,
    wait_gpu: Option<Instant>,
    /// Espera a que la GPU quede desactivada (o apagada).
    wait_gpu_off: Option<Instant>,
    /// `esperar_pixeles`: ventana, si por GPU, y tope.
    wait_pixels: Option<(usize, bool, Instant)>,
    /// `esperar_restaurada`: ventana, y tope.
    wait_restored: Option<(usize, Instant)>,
    /// Espera a que haya este numero de videos decodificandose en el proceso de GPU.
    wait_video_gpu: Option<(usize, Instant)>,
    /// `esperar_lienzos_gpu`: lienzos WebGL que el proceso de GPU compone, y el tope.
    wait_gl_layers: Option<(usize, Instant)>,
    /// `esperar_video_compuesto`: plazo (solo un tope contra cuelgues).
    wait_video_shown: Option<Instant>,
    /// `esperar_video_perdido`: plazo (solo un tope contra cuelgues).
    wait_video_lost: Option<Instant>,
    /// `repetir_hasta_vaciado`: guion de la pagina que repite el video, y plazo (solo un tope
    /// contra cuelgues).
    wait_drain: Option<(String, Instant)>,
    /// `esperar_caida`: texto que ha de decir alguna caida anotada, y plazo (igual).
    wait_crash: Option<(String, Instant)>,
    /// `esperar_fotogramas_gpu`: fotogramas de video mostrados en la GPU (`gpu_stats`) a los que
    /// llegar, y plazo (solo un tope contra cuelgues).
    wait_gpu_frames: Option<(u32, Instant)>,
    /// Videos perdidos por el proceso de GPU (`gpu_stats`) al ejecutar la ultima `gpu_matar`.
    lost_at_kill: u32,
    /// Pinturas por GDI al ejecutar la ultima `gpu_matar`.
    gdi_at_kill: u64,
    /// `esperar_gdi`: plazo (solo un tope contra cuelgues).
    wait_gdi: Option<Instant>,
    /// `esperar_incognito_sin_gpu`: plazo (solo un tope contra cuelgues).
    wait_incognito_off: Option<Instant>,
    /// `esperar_color`: ventana, color (rojo, verde, azul), pixeles que tiene que haber y plazo.
    wait_color: Option<(usize, [u8; 3], usize, Instant)>,
    /// `esperar_compuesta`: ventana y plazo.
    wait_composed: Option<(usize, Instant)>,
    /// `capturar` a la espera de que la pagina haya pintado en su superficie actual y la ventana
    /// lo presente: archivo, ventana, si ya se repinto con lo de la pagina y plazo (solo un tope
    /// contra cuelgues).
    wait_capture: Option<(PathBuf, usize, bool, Instant)>,
    /// `flotante_capturar`: archivo y plazo.
    wait_floating: Option<(PathBuf, Instant)>,
    /// `esperar_flotante_cuadros`: fotogramas que tiene que llegar a tener y plazo.
    wait_floating_frames: Option<(u64, Instant)>,
    /// `esperar_flotante_fin`: plazo.
    wait_floating_gone: Option<Instant>,
    /// `esperar_panel`: texto que espera en lo que ensenaria el panel multimedia y plazo.
    wait_panel: Option<(String, Instant)>,
    /// `esperar_titulo`: prefijo que espera en el titulo de la pestana activa y plazo.
    wait_title: Option<(String, Instant)>,
    /// `esperar_videos_quietos`: plazo (solo un tope contra cuelgues).
    wait_media_settled: Option<Instant>,
    /// `superficies_abandonadas`: las que faltan por pedir (0: ya pedidas, se espera a que se
    /// contesten todas) y plazo (solo un tope contra cuelgues).
    wait_abandoned: Option<(usize, Instant)>,
    /// `superficies_sin_recoger`: las que faltan por pedir, las pedidas (que se sueltan, sin
    /// recogerlas, cuando el proceso conteste a todas) y plazo (solo un tope contra cuelgues).
    wait_unclaimed: Option<(usize, Vec<crate::host::gpu::GpuPending>, Instant)>,
    /// Respuestas `SurfaceFailed` vistas por `superficies_sin_recoger`.
    surfaces_failed: usize,
    /// `superficie_enorme`: si se llego a pedir al proceso de GPU una superficie mas grande de lo
    /// que admite (no deberia: no la contestaria).
    huge_asked: Option<bool>,
    /// `esperar_titulo ... avance`: el plazo cuenta desde el ultimo cambio de titulo (el ultimo
    /// visto y lo que se alarga el plazo con cada cambio).
    title_progress: Option<(String, Duration)>,
    /// Dialogos de salida (`beforeunload`): la respuesta (`salida salir|cancelar`) y cuantos
    /// hubo (`salidas <archivo>`). Ni se pintan ni esperan. `esperar_salida <n> [s]`: hasta que
    /// haya habido `n`.
    leave: (bool, u32),
    wait_leave: Option<(u32, Instant)>,
    wait_cache: Option<(usize, Instant)>,
    /// `esperar_descargas`: cuantas descargas tiene que haber habido, todas ya decididas.
    wait_downloads: Option<(usize, Instant)>,
    wait_queue: Option<(usize, usize, Instant)>,
    wait_failed: Option<(usize, Instant)>,
    wait_prompt: Option<Instant>,
    wait_link: Option<Instant>,
    wait_dialog: Option<Instant>,
    /// Pestana en la que se espera ese dialogo (la activa si no se dijo).
    dialog_tab: Option<usize>,
    wait_held: Option<Instant>,
    /// `esperar_menu`: el contextual llega del renderer.
    wait_menu: Option<Instant>,
    /// Archivo donde cada dialogo de salida anota el titulo de su pestana (`anotar_salidas`).
    leave_log: Option<PathBuf>,
    /// `esperar_permiso`: hasta que la pestana tenga estas preguntas de permiso, o el tope.
    wait_permission: Option<(usize, Instant)>,
    wait_storage: Option<(String, Instant)>,
    /// `esperar_desplazamiento`: el que el navegador tiene anotado de la entrada activa, y plazo.
    wait_scroll: Option<(f32, Instant)>,
    /// `esperar_formulario`: el valor que se espera en lo anotado de la entrada actual.
    wait_form: Option<(String, Instant)>,
    /// `esperar_sesion` y `esperar_pestanas`: hasta que la sesion guardada, o las ventanas
    /// abiertas, se describan asi.
    wait_tabs: Option<(String, bool, Instant)>,
    /// `esperar_colgada` y `esperar_respuesta`: si la pestana activa debe quedar avisada o no.
    wait_hung: Option<(bool, Instant)>,
    /// `esperar_retirados`: hasta que no quede ningun renderer en retirada.
    wait_retired: Option<Instant>,
    /// `esperar_aviso`: hasta que algun renderer diga que esta parado esperando al navegador.
    wait_notice: Option<Instant>,
    /// Mayor hueco entre dos pasos (la interfaz bloqueada), desde la ultima orden `gpu`.
    last_step: Option<Instant>,
    max_gap: Duration,
    window: usize,
    base: PathBuf,
    /// Ultima posicion del raton que movio el guion (px fisicos de la ventana).
    mouse: Option<(i32, i32)>,
}

impl Runner {
    pub fn load(path: &Path) -> std::io::Result<Runner> {
        let text = std::fs::read_to_string(path)?;
        let text = text.trim_start_matches('\u{FEFF}');
        let lines = text.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty() && !l.starts_with('#')).collect();
        Ok(Runner {
            lines,
            pc: 0,
            may_expire: false,
            exhausted: false,
            wait_until: None,
            wait_load: None,
            wait_gpu: None,
            wait_gpu_off: None,
            wait_pixels: None,
            wait_composed: None,
            wait_restored: None,
            wait_video_gpu: None,
            wait_gl_layers: None,
            wait_video_shown: None,
            wait_video_lost: None,
            wait_drain: None,
            wait_crash: None,
            wait_gpu_frames: None,
            lost_at_kill: 0,
            gdi_at_kill: 0,
            wait_gdi: None,
            wait_incognito_off: None,
            wait_color: None,
            wait_capture: None,
            wait_floating: None,
            wait_floating_frames: None,
            wait_floating_gone: None,
            wait_panel: None,
            wait_title: None,
            wait_abandoned: None,
            wait_unclaimed: None,
            surfaces_failed: 0,
            huge_asked: None,
            wait_media_settled: None,
            title_progress: None,
            leave: (true, 0),
            wait_leave: None,
            wait_cache: None,
            wait_downloads: None,
            wait_queue: None,
            wait_failed: None,
            wait_prompt: None,
            wait_link: None,
            wait_dialog: None,
            dialog_tab: None,
            wait_held: None,
            wait_menu: None,
            leave_log: None,
            wait_permission: None,
            wait_storage: None,
            wait_scroll: None,
            wait_form: None,
            wait_tabs: None,
            wait_hung: None,
            wait_notice: None,
            wait_retired: None,
            last_step: None,
            max_gap: Duration::ZERO,
            window: 0,
            base: path.parent().map(Path::to_path_buf).unwrap_or_default(),
            mouse: None,
        })
    }

    /// Si el guion acabo porque un paso agoto su espera.
    pub fn exhausted(&self) -> bool {
        self.exhausted
    }

    /// El paso en curso agoto su espera (`missing`: lo que no llego). Devuelve si el guion tiene
    /// que acabar ahi.
    fn gave_up(&mut self, missing: &str) -> bool {
        let line = self.lines.get(self.pc.saturating_sub(1)).map_or("", String::as_str);
        if self.may_expire {
            log(&self.base, &format!("plazo agotado (esperado): {line}: {missing}"));
            return false;
        }
        let message = format!("plazo agotado: {line}: {missing}");
        log(&self.base, &message);
        // La carpeta del guion dice de que prueba es.
        let guion = self.base.file_name().unwrap_or_default().to_string_lossy();
        eprintln!("rsmium: guion de prueba ({guion}): {message}");
        self.exhausted = true;
        true
    }

    /// Aparecio un dialogo de salida en la pestana de titulo `title`: lo anota y devuelve si se
    /// sale.
    pub(crate) fn leave_dialog(&mut self, title: &str) -> bool {
        self.leave.1 += 1;
        if let Some(path) = &self.leave_log {
            let _ = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| writeln!(f, "{title}"));
        }
        self.leave.0
    }

    /// El raton real del sistema no participa en la prueba: solo pasan los movimientos que
    /// publico el propio guion con `mover`.
    pub fn mouse_allowed(&self, ev: &WindowEvent) -> bool {
        match ev {
            WindowEvent::MouseMove { x, y, area: HitArea::Client, .. } => self.mouse == Some((*x, *y)),
            WindowEvent::MouseMove { .. } | WindowEvent::MouseLeave => false,
            _ => true,
        }
    }

    fn path(&self, p: &str) -> PathBuf {
        let p = PathBuf::from(p);
        if p.is_absolute() { p } else { self.base.join(p) }
    }

    /// Ejecuta ordenes hasta una espera. Devuelve `true` al terminar el guion.
    pub fn step(&mut self, app: &mut App, el: &EventLoop) -> bool {
        let now = Instant::now();
        // Hueco desde que acabo el paso anterior: lo que tarda el propio guion (capturas,
        // informes) no es la interfaz bloqueada.
        if let Some(t) = self.last_step {
            self.max_gap = self.max_gap.max(now.saturating_duration_since(t));
        }
        let done = self.step_inner(app, el, now);
        self.last_step = Some(Instant::now());
        done
    }

    fn step_inner(&mut self, app: &mut App, el: &EventLoop, now: Instant) -> bool {
        if let Some(t) = self.wait_until {
            if now < t {
                return false;
            }
            self.wait_until = None;
        }
        if let Some(limit) = self.wait_load {
            let loading = app.windows.get(self.window).is_some_and(|w| w.tabs.iter().any(|t| t.loading));
            if loading && now < limit {
                return false;
            }
            self.wait_load = None;
            if loading && self.gave_up("la pagina seguia cargando") {
                return true;
            }
            // Margen para el ultimo fotograma.
            self.wait_until = Some(now + Duration::from_millis(300));
            return false;
        }
        if let Some((n, limit)) = self.wait_video_gpu {
            let have = app.s.procs.media.gpu_players();
            if have != n && now < limit {
                return false;
            }
            self.wait_video_gpu = None;
            if have != n && self.gave_up(&format!("hay {have} videos en la GPU")) {
                return true;
            }
        }
        if let Some((n, limit)) = self.wait_gl_layers {
            let have = gl_layers(app);
            if have != n && now < limit {
                return false;
            }
            self.wait_gl_layers = None;
            if have != n && self.gave_up(&format!("hay {have} lienzos en la GPU")) {
                return true;
            }
        }
        if let Some((path, w, redrawn, limit)) = &mut self.wait_capture {
            let (w, open, expired) = (*w, *w < app.windows.len(), now >= *limit);
            if open && !expired {
                if !page_drawn(app, w) {
                    return false;
                }
                if !*redrawn {
                    // La ventana se pinto antes de que llegara lo de la pagina: otra vez.
                    *redrawn = true;
                    app.windows[w].redraw();
                    app.window_event(el, w, WindowEvent::RedrawRequested);
                }
                if !presented(app, w) {
                    return false;
                }
            }
            if open && let Err(e) = capture(&app.windows[w].win, app.windows[w].gpu.as_ref(), path) {
                log(&self.base, &format!("captura {}: {e}", path.display()));
            }
            self.wait_capture = None;
            if open && expired && !(page_drawn(app, w) && presented(app, w)) && self.gave_up("la pagina no llego a pintarse y presentarse") {
                return true;
            }
        }
        if let Some((n, limit)) = self.wait_floating_frames {
            if app.floating.as_ref().is_none_or(|f| f.frames < n) {
                if now < limit {
                    return false;
                }
                log(&self.base, &format!("plazo agotado: esperar_flotante_cuadros (llegaron {:?})", app.floating.as_ref().map(|f| f.frames)));
            }
            self.wait_floating_frames = None;
        }
        if let Some((text, limit)) = &self.wait_panel {
            if !panel_line(app).contains(text.as_str()) {
                if now < *limit {
                    return false;
                }
                log(&self.base, &format!("plazo agotado: esperar_panel {text} ({})", panel_line(app)));
            }
            self.wait_panel = None;
        }
        if let Some(limit) = self.wait_floating_gone {
            if app.floating.is_some() {
                if now < limit {
                    return false;
                }
                log(&self.base, "plazo agotado: esperar_flotante_fin");
            }
            self.wait_floating_gone = None;
        }
        if let Some((path, limit)) = &self.wait_floating {
            if let Some(f) = &app.floating {
                if !f.presented() && now < *limit {
                    return false;
                }
                if let Err(e) = capture(&f.win, f.gpu(), path) {
                    log(&self.base, &format!("captura {}: {e}", path.display()));
                }
            }
            self.wait_floating = None;
        }
        if let Some(limit) = self.wait_video_lost {
            let lost = app.s.procs.media.gpu_stats()[3] > self.lost_at_kill;
            if !lost && now < limit {
                return false;
            }
            self.wait_video_lost = None;
            if !lost && self.gave_up("ningun video dejo la GPU") {
                return true;
            }
        }
        if let Some((js, limit)) = &self.wait_drain {
            let asked = app.s.procs.gpu.video_drains() > 0;
            if !asked && now < *limit {
                let w = self.window.min(app.windows.len().saturating_sub(1));
                if let Some(p) = app.windows.get(w).and_then(|x| x.tab().page) {
                    app.s.procs.test_eval(p, js);
                }
                self.wait_until = Some(now + Duration::from_millis(200));
                return false;
            }
            self.wait_drain = None;
            if !asked && self.gave_up("ningun video pidio a la GPU el vaciado de su final") {
                return true;
            }
        }
        if let Some((text, limit)) = &self.wait_crash {
            let log = app.s.procs.gpu.crash_log();
            let seen = log.iter().any(|c| c.contains(text.as_str()));
            if !seen && now < *limit {
                return false;
            }
            self.wait_crash = None;
            if !seen && self.gave_up(&format!("caidas {log:?}")) {
                return true;
            }
        }
        if let Some(limit) = self.wait_gdi {
            let painted = app.s.counts.gdi_frames.get() > self.gdi_at_kill;
            if !painted && now < limit {
                return false;
            }
            self.wait_gdi = None;
            if !painted && self.gave_up("la ventana no se pinto por GDI") {
                return true;
            }
        }
        if let Some(limit) = self.wait_incognito_off {
            let gpu = &app.s.procs.gpu_incognito;
            let off = matches!(gpu.status(), crate::host::gpu::GpuStatus::Idle) && gpu.pid().is_none();
            if !off && now < limit {
                return false;
            }
            self.wait_incognito_off = None;
            if !off && self.gave_up("el proceso de GPU de incognito sigue abierto") {
                return true;
            }
        }
        if let Some((w, rgb, n, limit)) = self.wait_color {
            let found = app.windows.get(w).map_or(n, |x| pixels_of(&x.win, x.gpu.as_ref(), rgb));
            if found < n && now < limit {
                return false;
            }
            self.wait_color = None;
            if found < n && self.gave_up(&format!("la ventana tiene {found} pixeles del color de {n}")) {
                return true;
            }
        }
        if let Some((target, limit)) = self.wait_gpu_frames {
            let shown = app.s.procs.media.gpu_stats()[2];
            if shown < target && now < limit {
                return false;
            }
            self.wait_gpu_frames = None;
            if shown < target && self.gave_up(&format!("la GPU mostro {shown} fotogramas de {target}")) {
                return true;
            }
        }
        if let Some(limit) = self.wait_video_shown {
            // Que haya un video en la GPU no quiere decir que ya se vea: falta su primer fotograma
            // decodificado y que la ventana lo presente compuesto (con el equipo cargado, segundos).
            let w = self.window.min(app.windows.len().saturating_sub(1));
            let shown = app.windows.get(w).is_some_and(|x| !x.gpu_video_boxes.is_empty() && x.gpu.is_some()) && presented(app, w);
            if !shown && now < limit {
                return false;
            }
            self.wait_video_shown = None;
            if !shown && self.gave_up("ningun video compuesto a la vista") {
                return true;
            }
        }
        if let Some(limit) = self.wait_gpu_off {
            let off = matches!(app.s.procs.gpu.status(), crate::host::gpu::GpuStatus::Unavailable(_) | crate::host::gpu::GpuStatus::Off);
            if !off && now < limit {
                return false;
            }
            self.wait_gpu_off = None;
            if !off && self.gave_up("la GPU sigue activada") {
                return true;
            }
            self.wait_until = Some(now + Duration::from_millis(300));
            return false;
        }
        if let Some(limit) = self.wait_gpu {
            let settled = gpu_settled(app);
            if !settled && now < limit {
                return false;
            }
            self.wait_gpu = None;
            if !settled && self.gave_up("la ventana no presenta por GPU ni se sabe que no lo hara") {
                return true;
            }
            self.wait_until = Some(now + Duration::from_millis(300));
            return false;
        }
        if let Some((w, limit)) = self.wait_restored {
            let ready = app.windows.get(w).is_none_or(|x| !x.minimized && x.restoring.is_none());
            if !ready && now < limit {
                return false;
            }
            self.wait_restored = None;
            if !ready && self.gave_up("la ventana restaurada no llego a pintarse") {
                return true;
            }
        }
        if let Some((w, limit)) = self.wait_composed {
            let same = app.windows.get(w).is_none_or(|x| x.gpu.as_ref().is_some_and(|g| composed(&x.win, g)));
            if !same && now < limit {
                return false;
            }
            self.wait_composed = None;
            if !same && self.gave_up("la ventana no muestra lo que presento la GPU") {
                return true;
            }
        }
        if let Some((w, gpu, limit)) = self.wait_pixels {
            let ready = app.windows.get(w).is_none_or(|x| {
                let (cw, ch) = x.win.inner_size();
                let shown = match &x.gpu {
                    Some(g) => gpu && g.has_surface(cw, ch) && g.up_to_date() && x.win.surface_bytes() == 0,
                    None => !gpu && x.win.has_surface(cw, ch),
                };
                shown && page_drawn(app, w)
            });
            if !ready && now < limit {
                return false;
            }
            self.wait_pixels = None;
            if !ready && self.gave_up("la ventana no llego a pintarse por donde se esperaba") {
                return true;
            }
        }
        if let Some((n, limit)) = self.wait_leave {
            if self.leave.1 < n && now < limit {
                return false;
            }
            self.wait_leave = None;
            if self.leave.1 < n && self.gave_up(&format!("hubo {} dialogos de salida", self.leave.1)) {
                return true;
            }
        }
        if let Some((n, limit)) = self.wait_cache {
            let w = self.window.min(app.windows.len().saturating_sub(1));
            let have = app.windows.get(w).map_or(0, |x| app.cached_pages(w, x.active));
            if have < n && now < limit {
                return false;
            }
            self.wait_cache = None;
            if have < n && self.gave_up(&format!("hay {have} paginas en la cache")) {
                return true;
            }
        }
        if let Some((n, limit)) = self.wait_downloads {
            let d = &app.s.downloads;
            let settled = d.len() >= n && d.iter().all(|x| x.rec.state != crate::profile::DL_IN_PROGRESS) && app.waiting.is_empty();
            if !settled && now < limit {
                return false;
            }
            self.wait_downloads = None;
            if !settled {
                let curso = d.iter().filter(|x| x.rec.state == crate::profile::DL_IN_PROGRESS).count();
                let missing = format!("hay {} descargas, {curso} en curso", d.len());
                if self.gave_up(&missing) {
                    return true;
                }
            }
        }
        if let Some(limit) = self.wait_link {
            let shown = app.windows.get(self.window).is_some_and(|x| x.tab().hover_url.is_some());
            if !shown && now < limit {
                return false;
            }
            self.wait_link = None;
            if !shown && self.gave_up("no aparecio ningun enlace") {
                return true;
            }
        }
        if let Some(limit) = self.wait_dialog {
            let shown = app.windows.get(self.window).is_some_and(|x| x.tabs.get(self.dialog_tab.unwrap_or(x.active)).is_some_and(|t| t.dialog.is_some()));
            if !shown && now < limit {
                return false;
            }
            self.wait_dialog = None;
            if !shown && self.gave_up("no aparecio ningun dialogo") {
                return true;
            }
        }
        if let Some(limit) = self.wait_menu {
            let shown = app.windows.get(self.window).is_some_and(|x| matches!(x.overlay, Some(Overlay::Menu(_))));
            if !shown && now < limit {
                return false;
            }
            self.wait_menu = None;
            if !shown {
                log(&self.base, "esperar_menu: plazo agotado");
            }
        }
        if let Some(limit) = self.wait_held {
            let held = app.windows.iter().flat_map(|w| &w.tabs).any(|t| t.nav.as_ref().is_some_and(|n| n.held.is_some()));
            if !held && app.s.downloads.is_empty() && now < limit {
                return false;
            }
            self.wait_held = None;
            if !held && app.s.downloads.is_empty() && self.gave_up("ninguna respuesta retenida ni descarga") {
                return true;
            }
        }
        if let Some(limit) = self.wait_prompt {
            let asked = app.windows.get(self.window).is_some_and(|x| x.tab().download_prompt.is_some());
            if !asked && now < limit {
                return false;
            }
            self.wait_prompt = None;
            if !asked && self.gave_up("no llego la pregunta de descarga") {
                return true;
            }
        }
        if let Some((active, queued, limit)) = self.wait_queue {
            let now_active = app.s.downloads.iter().filter(|x| x.rec.state == crate::profile::DL_IN_PROGRESS).count();
            let met = now_active == active && app.waiting.len() == queued;
            if !met && now < limit {
                return false;
            }
            self.wait_queue = None;
            if !met && self.gave_up(&format!("hay {now_active} {}", app.waiting.len())) {
                return true;
            }
        }
        if let Some((n, limit)) = self.wait_failed {
            let failed = app.s.downloads.iter().filter(|x| x.rec.state == crate::profile::DL_FAILED).count();
            if failed < n && now < limit {
                return false;
            }
            self.wait_failed = None;
            if failed < n && self.gave_up(&format!("hay {failed} fallidas")) {
                return true;
            }
        }
        if let Some(limit) = self.wait_media_settled {
            let seeking = app.s.procs.media.seeking();
            if seeking && now < limit {
                return false;
            }
            self.wait_media_settled = None;
            if seeking && self.gave_up("un reproductor sigue a mitad de un salto") {
                return true;
            }
        }
        if let Some((n, limit)) = self.wait_abandoned {
            let w = self.window.min(app.windows.len().saturating_sub(1));
            let Some(win) = app.windows.get(w) else { return true };
            let host = win.gpu_host(&app.s);
            if n > 0 {
                if !host.running() {
                    if now < limit {
                        return false;
                    }
                    if self.gave_up("el proceso de GPU no arranco") {
                        return true;
                    }
                }
                // Como una ventana que deja de esperar justo despues de pedirla, `n` veces seguidas.
                for _ in 0..n {
                    drop(crate::host::gpu::GpuPending::request(host, &win.win));
                }
                self.wait_abandoned = Some((0, now + Duration::from_secs(60)));
                return false;
            }
            let in_flight = host.surfaces_in_flight();
            if in_flight > 0 && now < limit {
                return false;
            }
            self.wait_abandoned = None;
            if in_flight > 0 && self.gave_up(&format!("{in_flight} superficies sin contestar")) {
                return true;
            }
        }
        if let Some((n, list, limit)) = &mut self.wait_unclaimed {
            let w = self.window.min(app.windows.len().saturating_sub(1));
            let Some(win) = app.windows.get(w) else { return true };
            let host = win.gpu_host(&app.s);
            if *n > 0 {
                let expired = now >= *limit;
                if !host.running() {
                    if !expired {
                        return false;
                    }
                    if self.gave_up("el proceso de GPU no arranco") {
                        return true;
                    }
                }
                let Some((n, list, limit)) = &mut self.wait_unclaimed else { return false };
                for _ in 0..*n {
                    list.extend(crate::host::gpu::GpuPending::request(host, &win.win));
                }
                (*n, *limit) = (0, now + Duration::from_secs(60));
                return false;
            }
            let unanswered = list.iter().filter(|p| p.answered().is_none()).count();
            if unanswered > 0 && now < *limit {
                return false;
            }
            if unanswered > 0 && self.gave_up(&format!("{unanswered} superficies sin contestar")) {
                return true;
            }
            let Some((_, list, _)) = &self.wait_unclaimed else { return false };
            // Contestadas todas y sin recoger: al soltarlas, el proceso tiene que liberarlas.
            self.surfaces_failed += list.iter().filter(|p| p.answered() == Some(false)).count();
            self.wait_unclaimed = None;
        }
        if let Some((prefix, limit)) = &mut self.wait_title {
            let w = self.window.min(app.windows.len().saturating_sub(1));
            let title = app.windows.get(w).map(|x| x.tab().title()).unwrap_or_default();
            let done = title.starts_with(prefix.as_str());
            // Con `avance`, mientras la pagina siga cambiando el titulo no se rinde.
            if let Some((last, span)) = &mut self.title_progress
                && *last != title
            {
                *last = title.to_string();
                *limit = now + *span;
            }
            if !done && now < *limit {
                return false;
            }
            let missing = (!done).then(|| format!("titulo {title:?}"));
            self.wait_title = None;
            self.title_progress = None;
            if missing.is_some_and(|m| self.gave_up(&m)) {
                return true;
            }
            // Margen para que se pinte el fotograma que acompana al titulo.
            self.wait_until = Some(now + Duration::from_millis(300));
            return false;
        }
        if let Some(limit) = self.wait_retired {
            let left = app.s.procs.retiring_count();
            if left > 0 && now < limit {
                return false;
            }
            self.wait_retired = None;
            if left > 0 && self.gave_up("sigue algun renderer en retirada") {
                return true;
            }
        }
        if let Some(limit) = self.wait_notice {
            let seen = app.s.procs.waited_notices() > 0;
            if !seen && now < limit {
                return false;
            }
            self.wait_notice = None;
            if !seen && self.gave_up("ningun renderer aviso de que esperaba") {
                return true;
            }
        }
        if let Some((hung, limit)) = self.wait_hung {
            let w = self.window.min(app.windows.len().saturating_sub(1));
            let have = app.windows.get(w).is_some_and(|x| x.tab().hung);
            if have != hung && now < limit {
                return false;
            }
            self.wait_hung = None;
            if have != hung && self.gave_up(if hung { "no se aviso de que no responde" } else { "sigue avisada como que no responde" }) {
                return true;
            }
        }
        if let Some((value, limit)) = &self.wait_storage {
            let store = app.windows.get(self.window.min(app.windows.len().saturating_sub(1))).map(|x| x.tab().storage.clone());
            let done = store.is_some_and(|s| s.origins().iter().any(|o| s.area("", o).iter().any(|i| i.1 == *value)));
            if !done && now < *limit {
                return false;
            }
            let missing = (!done).then(|| format!("sessionStorage sin {value:?}"));
            self.wait_storage = None;
            if missing.is_some_and(|m| self.gave_up(&m)) {
                return true;
            }
        }
        if let Some((y, limit)) = self.wait_scroll {
            let w = self.window.min(app.windows.len().saturating_sub(1));
            let have = app.windows.get(w).and_then(|x| x.tab().entry()).map(|e| e.state.scroll.1);
            if have != Some(y) && now < limit {
                return false;
            }
            self.wait_scroll = None;
            if have != Some(y) && self.gave_up(&format!("el desplazamiento anotado es {have:?}, no {y}")) {
                return true;
            }
        }
        if let Some((value, limit)) = &self.wait_form {
            let w = self.window.min(app.windows.len().saturating_sub(1));
            let entry = app.windows.get(w).and_then(|x| x.tab().entry());
            let mut forms = entry.iter().flat_map(|e| e.state.form.as_deref().into_iter().chain(e.state.frames.iter().map(|f| &f.form)));
            let have = forms.any(|f| f.controls.iter().any(|c| c.values.iter().any(|v| v == value)));
            if !have && now < *limit {
                return false;
            }
            let missing = (!have).then(|| format!("lo anotado de los formularios no tiene {value:?}"));
            self.wait_form = None;
            if missing.is_some_and(|m| self.gave_up(&m)) {
                return true;
            }
        }
        if let Some((want, open, limit)) = &self.wait_tabs {
            let have = if *open {
                open_tabs(app)
            } else {
                let saved = app.s.profile.session.iter().map(|w| describe_tabs(w.tabs.iter().map(|t| (t.url.clone(), t.pinned)), w.active as usize));
                saved.collect::<Vec<_>>().join(" | ")
            };
            if have != *want && now < *limit {
                return false;
            }
            let missing = (have != *want).then(|| format!("{} {have:?}, no {want:?}", if *open { "hay abiertas" } else { "la sesion guardada es" }));
            self.wait_tabs = None;
            if missing.is_some_and(|m| self.gave_up(&m)) {
                return true;
            }
        }
        if let Some((n, limit)) = self.wait_permission {
            let w = self.window.min(app.windows.len().saturating_sub(1));
            let asked = app.windows.get(w).is_some_and(|x| usize::from(x.tab().permission.is_some()) + x.tab().permission_queue.len() >= n);
            if !asked && now < limit {
                return false;
            }
            self.wait_permission = None;
            if !asked && self.gave_up("no llego ninguna pregunta") {
                return true;
            }
            self.wait_until = Some(now + Duration::from_millis(50));
            return false;
        }
        while self.pc < self.lines.len() {
            let line = self.lines[self.pc].clone();
            self.pc += 1;
            let step = line.strip_prefix("quiza ").map(str::trim_start);
            self.may_expire = step.is_some();
            let line = step.unwrap_or(&line);
            let (cmd, rest) = line.split_once(' ').unwrap_or((line, ""));
            let args: Vec<&str> = rest.split_whitespace().collect();
            let num = |i: usize| args.get(i).and_then(|a| a.parse::<f32>().ok()).unwrap_or(0.0);
            if app.windows.is_empty() {
                return true;
            }
            // Como tras cada tanda de sucesos: la orden anterior pudo cambiar de pestana o de ventana.
            app.settle_dialogs();
            let w = self.window.min(app.windows.len() - 1);
            let scale = app.windows[w].scale;
            let px = |v: f32| (v * scale).round() as i32;
            match cmd {
                "esperar" => {
                    self.wait_until = Some(now + Duration::from_millis(num(0) as u64));
                    return false;
                }
                "esperar_video_gpu" => {
                    // `esperar_video_gpu <n> [s]`: hasta que haya `n` videos en la GPU (el tope, 180 s
                    // por defecto, solo protege de una prueba colgada).
                    let n = args.first().and_then(|a| a.parse::<usize>().ok()).unwrap_or(0);
                    let secs = args.get(1).and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_video_gpu = Some((n, now + Duration::from_secs(secs)));
                    return false;
                }
                "esperar_descargas" => {
                    // `esperar_descargas <n> [s]`: el tope (300 s por defecto) solo protege de una
                    // prueba colgada; con el equipo cargado, escribir y renombrar puede tardar.
                    let n = args.first().and_then(|a| a.parse::<usize>().ok()).unwrap_or(0);
                    let secs = args.get(1).and_then(|a| a.parse::<u64>().ok()).unwrap_or(300).clamp(1, 600);
                    self.wait_downloads = Some((n, now + Duration::from_secs(secs)));
                    return false;
                }
                "esperar_cola" => {
                    // `esperar_cola <en_curso> <en_cola> [s]`: el tope (300 s) solo protege de una
                    // prueba colgada.
                    let secs = args.get(2).and_then(|a| a.parse::<u64>().ok()).unwrap_or(300).clamp(1, 600);
                    self.wait_queue = Some((num(0) as usize, num(1) as usize, now + Duration::from_secs(secs)));
                    return false;
                }
                "esperar_fallidas" => {
                    let n = args.first().and_then(|a| a.parse::<usize>().ok()).unwrap_or(0);
                    let secs = args.get(1).and_then(|a| a.parse::<u64>().ok()).unwrap_or(300).clamp(1, 600);
                    self.wait_failed = Some((n, now + Duration::from_secs(secs)));
                    return false;
                }
                "esperar_enlace" => {
                    let secs = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(120).clamp(1, 600);
                    self.wait_link = Some(now + Duration::from_secs(secs));
                    return false;
                }
                "esperar_dialogo" => {
                    let secs = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(120).clamp(1, 600);
                    self.wait_dialog = Some(now + Duration::from_secs(secs));
                    self.dialog_tab = args.get(1).and_then(|a| a.parse().ok());
                    return false;
                }
                "esperar_menu" => {
                    let secs = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(120).clamp(1, 600);
                    self.wait_menu = Some(now + Duration::from_secs(secs));
                    return false;
                }
                "esperar_retenida" => {
                    let secs = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(120).clamp(1, 600);
                    self.wait_held = Some(now + Duration::from_secs(secs));
                    return false;
                }
                "esperar_pregunta_descarga" => {
                    // `esperar_pregunta_descarga [s]`: hasta que la pestana activa pregunte si deja
                    // descargar varios archivos.
                    let secs = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(300).clamp(1, 600);
                    self.wait_prompt = Some(now + Duration::from_secs(secs));
                    return false;
                }
                "descargas" => {
                    let path = self.path(rest);
                    let d = &app.s.downloads;
                    let count = |st: u8| d.iter().filter(|x| x.rec.state == st).count();
                    let mut line = format!(
                        "lista {} en_curso {} completas {} fallidas {} en_cola {}",
                        d.len(),
                        count(crate::profile::DL_IN_PROGRESS),
                        count(crate::profile::DL_COMPLETE),
                        count(crate::profile::DL_FAILED),
                        app.waiting.len()
                    );
                    for x in d.iter().filter(|x| x.reason.is_some()) {
                        line += &format!("\n{}: {}", x.rec.name, x.reason.unwrap_or_default());
                    }
                    let _ = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| writeln!(f, "{line}"));
                }
                "esperar_lienzos_gpu" => {
                    // `esperar_lienzos_gpu <n> [s]`: hasta que el proceso de GPU componga `n` lienzos
                    // WebGL en las pestanas activas (el tope, 180 s por defecto, solo protege de una
                    // prueba colgada).
                    let n = args.first().and_then(|a| a.parse::<usize>().ok()).unwrap_or(0);
                    let secs = args.get(1).and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_gl_layers = Some((n, now + Duration::from_secs(secs)));
                    return false;
                }
                "repetir_hasta_vaciado" => {
                    // `repetir_hasta_vaciado <js>`: hasta que el proceso de GPU deba contestar al
                    // vaciado del final de un video. Mientras no, ejecuta en la pagina `js`, que
                    // vuelve a poner el video desde el principio si ya termino: con el equipo cargado
                    // puede haber pasado a software y terminado sin pedirle nada a la GPU (el tope, 180 s,
                    // solo protege de una prueba colgada).
                    self.wait_drain = Some((rest.to_string(), now + Duration::from_secs(180)));
                    return false;
                }
                "esperar_caida" => {
                    // `esperar_caida <texto>`: hasta que alguna caida anotada del proceso de GPU lo
                    // diga (el tope, 180 s, solo protege de una prueba colgada).
                    self.wait_crash = Some((rest.to_string(), now + Duration::from_secs(180)));
                    return false;
                }
                "esperar_video_perdido" => {
                    // `esperar_video_perdido [s]`: hasta que, desde la ultima `gpu_matar`, algun video
                    // haya dejado la GPU por la caida. Con el equipo cargado puede volver a ella antes de
                    // que la interfaz mire `videos_gpu` (el tope, 180 s por defecto, solo protege de una
                    // prueba colgada).
                    let secs = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_video_lost = Some(now + Duration::from_secs(secs));
                    return false;
                }
                "esperar_fotogramas_gpu" => {
                    // `esperar_fotogramas_gpu <n> [s]`: hasta que la GPU haya mostrado `n` fotogramas de
                    // video mas (el tope, 180 s por defecto, solo protege de una prueba colgada).
                    let n = args.first().and_then(|a| a.parse::<u32>().ok()).unwrap_or(1);
                    let secs = args.get(1).and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_gpu_frames = Some((app.s.procs.media.gpu_stats()[2].saturating_add(n), now + Duration::from_secs(secs)));
                    return false;
                }
                "esperar_video_compuesto" => {
                    // `esperar_video_compuesto [s]`: hasta que la ventana presente por GPU algun video
                    // compuesto debajo de la pagina (el tope, 180 s por defecto, solo protege de una
                    // prueba colgada).
                    let secs = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_video_shown = Some(now + Duration::from_secs(secs));
                    return false;
                }
                "esperar_gpu" => {
                    // Plazo opcional en segundos. Es solo un tope contra cuelgues de la prueba: con el
                    // equipo saturado arrancar el proceso puede llevar decenas de segundos.
                    let secs = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_gpu = Some(now + Duration::from_secs(secs));
                    self.wait_until = Some(now + Duration::from_millis(150));
                    return false;
                }
                "esperar_gpu_desactivada" => {
                    // Hasta que tres caidas desactiven la GPU (tope opcional en segundos).
                    let secs = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(280).clamp(1, 600);
                    self.wait_gpu_off = Some(now + Duration::from_secs(secs));
                    self.wait_until = Some(now + Duration::from_millis(150));
                    return false;
                }
                "esperar_carga" => {
                    self.wait_load = Some(now + Duration::from_secs(180));
                    self.wait_until = Some(now + Duration::from_millis(150));
                    return false;
                }
                "esperar_videos_quietos" => {
                    // `esperar_videos_quietos [s]`: hasta que ningun reproductor este en mitad de un
                    // salto (tambien los del navegador, como la vuelta a la posicion de una pausa):
                    // su imagen ya es la de su posicion. Tope de 180 s por omision contra cuelgues.
                    let secs = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_media_settled = Some(now + Duration::from_secs(secs));
                    self.wait_until = Some(now + Duration::from_millis(50));
                    return false;
                }
                "superficies_abandonadas" => {
                    // `superficies_abandonadas <n>`: con el proceso de GPU en marcha, pide `n`
                    // superficies para la ventana y deja de esperarlas en el acto; luego espera a que
                    // el proceso conteste a todas (tope: 180 s para arrancar, 60 s para contestar).
                    let n = args.first().and_then(|a| a.parse::<usize>().ok()).unwrap_or(1).clamp(1, 1000);
                    self.wait_abandoned = Some((n, now + Duration::from_secs(180)));
                    return false;
                }
                "superficies_sin_recoger" => {
                    // `superficies_sin_recoger <n>`: con el proceso de GPU en marcha, pide `n`
                    // superficies para la ventana, espera a que el proceso conteste a todas y las
                    // suelta sin recogerlas (tope: 180 s para arrancar, 60 s para contestar). Las que
                    // no pudo crear se cuentan en `superficies_fallidas` (orden `gpu`).
                    let n = args.first().and_then(|a| a.parse::<usize>().ok()).unwrap_or(1).clamp(1, 1000);
                    self.wait_unclaimed = Some((n, Vec::new(), now + Duration::from_secs(180)));
                    return false;
                }
                "superficie_enorme" => {
                    // Pide una superficie mas ancha de lo que admite el proceso de GPU (el sistema no
                    // dejaria crear una ventana asi): no debe llegar a pedirse.
                    let host = app.windows[w].gpu_host(&app.s);
                    let side = rsm_protocol::gpu::MAX_SURFACE_SIDE + 1;
                    self.huge_asked = Some(crate::host::gpu::GpuPending::request_size(host, side, 1).is_some());
                }
                "esperar_titulo" => {
                    // `esperar_titulo <prefijo> [segundos] [avance]`: hasta que el titulo empiece por el
                    // prefijo (lo pone la pagina cuando termina), sin depender de la carga de la maquina.
                    // Con `avance`, los segundos cuentan desde el ultimo cambio de titulo: una pagina
                    // que va dejando en el titulo lo que avanza no se corta por ir lenta, solo si se para.
                    // Un titulo con espacios se leeria como un prefijo con otro plazo: se dice.
                    if args.get(1).is_some_and(|a| a.parse::<u64>().is_err()) || args.get(2).is_some_and(|a| *a != "avance") {
                        return self.gave_up("el prefijo no puede llevar espacios");
                    }
                    let secs = args.get(1).and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    let span = Duration::from_secs(secs);
                    self.wait_title = Some((args.first().copied().unwrap_or("").to_string(), now + span));
                    self.title_progress = (args.get(2) == Some(&"avance")).then(|| (String::new(), span));
                    self.wait_until = Some(now + Duration::from_millis(50));
                    return false;
                }
                "esperar_retirados" => {
                    let secs = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_retired = Some(now + Duration::from_secs(secs));
                    return false;
                }
                "esperar_aviso" => {
                    let secs = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_notice = Some(now + Duration::from_secs(secs));
                    return false;
                }
                "esperar_colgada" | "esperar_respuesta" => {
                    let secs = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_hung = Some((cmd == "esperar_colgada", now + Duration::from_secs(secs)));
                    return false;
                }
                "esperar_desplazamiento" => {
                    // `esperar_desplazamiento <y> [segundos]`: hasta que el renderer lo haya dicho.
                    let y = args.first().and_then(|a| a.parse().ok()).unwrap_or(0.0);
                    let secs = args.get(1).and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_scroll = Some((y, now + Duration::from_secs(secs)));
                    return false;
                }
                "esperar_formulario" => {
                    // `esperar_formulario <valor> [segundos]`: hasta que el renderer haya dicho que un
                    // control de la entrada actual tiene ese valor.
                    let value = args.first().copied().unwrap_or("").to_string();
                    let secs = args.get(1).and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_form = Some((value, now + Duration::from_secs(secs)));
                    return false;
                }
                "esperar_almacen" => {
                    // `esperar_almacen <valor> [segundos]`: hasta que el `sessionStorage` de la pestana
                    // (el que guarda el navegador) tenga ese valor.
                    let value = args.first().copied().unwrap_or("").to_string();
                    let secs = args.get(1).and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_storage = Some((value, now + Duration::from_secs(secs)));
                    return false;
                }
                "esperar_permiso" => {
                    // `esperar_permiso [segundos] [n]`: hasta que la pestana muestre una pregunta de permiso
                    // (y, con `n`, haya `n` entre ella y las que esperan turno).
                    let secs = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    let n = args.get(1).and_then(|a| a.parse::<usize>().ok()).unwrap_or(1);
                    self.wait_permission = Some((n, now + Duration::from_secs(secs)));
                    return false;
                }
                "ventana" => self.window = num(0) as usize,
                "tecla" => {
                    let repeat = rest.ends_with(" repetida");
                    let (key, mods) = parse_key(rest.trim_end_matches(" repetida"));
                    let k = KeyEvent { key, scancode: 0, extended: false, pressed: true, repeat, mods };
                    app.window_event(el, w, WindowEvent::Key(k));
                    if w < app.windows.len() {
                        app.window_event(el, w, WindowEvent::Key(KeyEvent { pressed: false, ..k }));
                    }
                }
                "teclear" => app.window_event(el, w, WindowEvent::Text(rest.to_string())),
                // Mensaje real de raton publicado a la propia ventana (pasa por el bucle de eventos).
                "mover" => {
                    let (x, y) = (px(num(0)), px(num(1)));
                    self.mouse = Some((x, y));
                    app.windows[w].win.simulate_mouse_move(x, y);
                }
                "simular" => simulate(app, w, rest),
                // Movimiento relativo del raton, como el que da la ventana con el puntero bloqueado.
                "mover_relativo" => {
                    let ev = WindowEvent::MouseMotion { dx: num(0) as i32, dy: num(1) as i32, mods: Modifiers::default() };
                    app.window_event(el, w, ev);
                }
                // La ventana deja de ser la que el usuario tiene delante.
                "desenfocar" => app.window_event(el, w, WindowEvent::Focused(false)),
                // Adelanta el reloj de las preguntas, parado desde la primera vez.
                "reloj" => {
                    // Antes se pinta: los plazos cuentan desde lo que ya esta a la vista.
                    for i in 0..app.windows.len() {
                        app.windows[i].redraw();
                        app.window_event(el, i, WindowEvent::RedrawRequested);
                    }
                    app.s.clock.advance(Duration::from_millis(num(0) as u64));
                    app.tick_permissions();
                    app.tick_history_press();
                }
                // El boton izquierdo por separado: `pulsar x y` lo aprieta y `soltar x y` lo suelta.
                "pulsar" | "soltar" => {
                    app.windows[w].redraw();
                    app.window_event(el, w, WindowEvent::RedrawRequested);
                    let (x, y, button, m) = (px(num(0)), px(num(1)), MouseButton::Left, Modifiers::default());
                    self.mouse = Some((x, y));
                    app.window_event(el, w, WindowEvent::MouseMove { x, y, area: HitArea::Client, mods: m });
                    let ev = if cmd == "pulsar" {
                        WindowEvent::MouseDown { button, x, y, area: HitArea::Client, clicks: 1, mods: m }
                    } else {
                        WindowEvent::MouseUp { button, x, y, area: HitArea::Client, mods: m }
                    };
                    app.window_event(el, w, ev);
                }
                "clic" | "clic_pregunta" | "clic_menu" => {
                    let (x, y) = if cmd == "clic" {
                        (px(num(0)), px(num(1)))
                    } else {
                        // En el boton tal como se pinta ahora.
                        app.windows[w].redraw();
                        app.window_event(el, w, WindowEvent::RedrawRequested);
                        let win = &app.windows[w];
                        let wanted = |h: &Hit| match args.first().copied() {
                            // La entrada del menu abierto cuya orden se escribe asi.
                            Some(entry) if cmd == "clic_menu" => matches!(h, Hit::MenuItem(i) if menu_entry(win, *i).contains(entry)),
                            // En el aviso de que la pagina no responde: esperar, o cerrarla.
                            Some("permitir") => matches!(h, Hit::PermAllow | Hit::DownloadsAllow | Hit::DialogOk | Hit::HangWait),
                            Some("silenciar") => matches!(h, Hit::DialogMute),
                            // El boton del indicador de captura.
                            Some("grabacion") => matches!(h, Hit::Recording),
                            // El boton de la barra de los ajustes sin leer.
                            Some("reintentar") => matches!(h, Hit::RetrySettings),
                            _ => matches!(h, Hit::PermBlock | Hit::DownloadsBlock | Hit::DialogCancel | Hit::HangKill),
                        };
                        let Some((r, _)) = win.hits.iter().find(|(_, h)| wanted(h)) else {
                            log(&self.base, "clic_pregunta: no hay pregunta a la vista");
                            return false;
                        };
                        (((r.x + r.w / 2.0) * win.scale) as i32, ((r.y + r.h / 2.0) * win.scale) as i32)
                    };
                    let button = match args.get(2).copied() {
                        Some("derecho") => MouseButton::Right,
                        Some("central") => MouseButton::Middle,
                        _ => MouseButton::Left,
                    };
                    let clicks = if args.get(2) == Some(&"doble") { 2 } else { 1 };
                    let m = Modifiers::default();
                    self.mouse = Some((x, y));
                    app.window_event(el, w, WindowEvent::MouseMove { x, y, area: HitArea::Client, mods: m });
                    app.window_event(el, w, WindowEvent::MouseDown { button, x, y, area: HitArea::Client, clicks, mods: m });
                    if w < app.windows.len() {
                        app.window_event(el, w, WindowEvent::MouseUp { button, x, y, area: HitArea::Client, mods: m });
                    }
                    if cmd == "clic_menu" {
                        // Las zonas de las entradas siguen hasta que se repinta: sin esto, el
                        // siguiente clic daria en el menu ya cerrado.
                        app.windows[w].redraw();
                        app.window_event(el, w, WindowEvent::RedrawRequested);
                    }
                }
                "rueda" => app.window_event(
                    el,
                    w,
                    WindowEvent::Wheel {
                        x: px(num(0)),
                        y: px(num(1)),
                        delta_x: 0.0,
                        delta_y: num(2),
                        precise: false,
                        mods: Modifiers { ctrl: args.get(3) == Some(&"ctrl"), ..Modifiers::default() },
                    },
                ),
                "navegar" => app.exec(el, w, Cmd::Go(rest.to_string(), false)),
                "descartar" => {
                    let t = num(0) as usize;
                    if t < app.windows[w].tabs.len() && t != app.windows[w].active {
                        app.discard(w, t);
                    }
                }
                "cerrar_ventana" => app.exec(el, w, Cmd::CloseWindow),
                "colgar" => {
                    // `colgar <archivo>`: lo escribe y deja de atender a nadie, como colgado.
                    let _ = std::fs::write(self.path(rest), b"");
                    std::thread::sleep(Duration::from_secs(600));
                }
                // Como si Windows le diera el foco (las pruebas no activan ventanas).
                "enfocar" => app.window_event(el, w, WindowEvent::Focused(true)),
                "tema" => {
                    let v = match rest {
                        "claro" => crate::profile::THEME_LIGHT,
                        "oscuro" => crate::profile::THEME_DARK,
                        _ => crate::profile::THEME_SYSTEM,
                    };
                    app.exec(el, w, Cmd::Page(PageAction::Setting(SettingChange::Theme(v))));
                }
                // `mando <puesto> <botones en hexadecimal>` o `mando <puesto> quitar`, en los de mentira.
                #[cfg(feature = "pruebas")]
                "mando" => {
                    let (slot, what) = rest.split_once(' ').unwrap_or((rest, ""));
                    let pad = u16::from_str_radix(what, 16).ok().map(|buttons| rsm_sys::gamepad::Pad { buttons, ..Default::default() });
                    crate::devices::fake_pads().set(slot.parse().unwrap_or(0), pad);
                }
                // `sensor <0..3> <x> <y> <z> <w>`: lo que dice un sensor de mentira (ver `sensors::KINDS`).
                #[cfg(feature = "pruebas")]
                "sensor" => {
                    let v = |i: usize| args.get(i).and_then(|a| a.parse::<f64>().ok()).unwrap_or(0.0);
                    if let Some(&kind) = args.first().and_then(|a| a.parse::<usize>().ok()).and_then(|i| rsm_devices::sensors::KINDS.get(i)) {
                        crate::devices::fake_sensors().set(kind, rsm_sys::sensors::Reading { x: v(1), y: v(2), z: v(3), w: v(4) });
                    }
                }
                "orden" => {
                    let c = match rest {
                        "continuar_http" => Some(Cmd::Page(PageAction::ContinueHttp)),
                        "marcador" => Some(Cmd::ToggleBookmark),
                        "barra_marcadores" => Some(Cmd::ToggleBookmarksBar),
                        "volver" => Some(Cmd::Back),
                        "avanzar" => Some(Cmd::Forward),
                        "salir_navegador" => Some(Cmd::Exit),
                        "nueva_ventana" => Some(Cmd::NewWindow),
                        "fijar" => Some(Cmd::PinTab(app.windows[w].active)),
                        "duplicar" => Some(Cmd::DuplicateTab(app.windows[w].active)),
                        "nueva_incognito" => Some(Cmd::NewIncognito),
                        "recargar" => Some(Cmd::Reload),
                        "permitir" => Some(Cmd::PermissionReply(true)),
                        "bloquear" => Some(Cmd::PermissionReply(false)),
                        "restablecer_permisos" => Some(Cmd::ResetPermissions),
                        "dejar_de_usar" => Some(Cmd::StopCapture),
                        "bloquear_captura" => Some(Cmd::BlockCapture),
                        "cookies_terceros" => Some(Cmd::ToggleThirdPartyCookies),
                        "scripts_sitio" => Some(Cmd::ToggleSiteScripts),
                        "permitir_cookies_sitio" => Some(Cmd::SiteCookieRule(SiteRule::Allow)),
                        "bloquear_cookies_sitio" => Some(Cmd::SiteCookieRule(SiteRule::Block)),
                        "borrar_al_salir_sitio" => Some(Cmd::SiteCookieRule(SiteRule::ClearOnExit)),
                        "borrar_al_cerrar" => Some(Cmd::Page(PageAction::Setting(SettingChange::ClearOnExit(true)))),
                        "no_borrar_al_cerrar" => Some(Cmd::Page(PageAction::Setting(SettingChange::ClearOnExit(false)))),
                        "matar_pagina" => Some(Cmd::KillHung),
                        "terceros_incognito" => Some(Cmd::Page(PageAction::Setting(SettingChange::ThirdPartyCookies(1)))),
                        "terceros_permitir" => Some(Cmd::Page(PageAction::Setting(SettingChange::ThirdPartyCookies(2)))),
                        // El boton de «Borrar datos de navegacion».
                        "borrar_datos" => Some(Cmd::Page(PageAction::DoClear)),
                        // El de la informacion del sitio de la pestana activa.
                        "borrar_sitio" => Some(Cmd::ClearSiteData),
                        "inicio_nueva" => Some(Cmd::Page(PageAction::Setting(SettingChange::Startup(crate::profile::STARTUP_NEW_TAB)))),
                        "inicio_continuar" => Some(Cmd::Page(PageAction::Setting(SettingChange::Startup(crate::profile::STARTUP_CONTINUE)))),
                        "guardar_formularios" => Some(Cmd::Page(PageAction::Setting(SettingChange::FormText(true)))),
                        "no_guardar_formularios" => Some(Cmd::Page(PageAction::Setting(SettingChange::FormText(false)))),
                        _ => None,
                    };
                    match c {
                        Some(c) => app.exec(el, w, c),
                        None => log(&self.base, &format!("orden desconocida: {rest}")),
                    }
                }
                "capturar" => {
                    let path = self.path(rest);
                    // Pinta lo pendiente antes de capturar.
                    app.windows[w].redraw();
                    app.window_event(el, w, WindowEvent::RedrawRequested);
                    // La pagina puede no haber pintado aun en su superficie actual (recien creada o
                    // con otro tamano, con el renderer ocupado) y, por GPU, lo pintado se ve cuando
                    // su proceso lo presenta: con el equipo cargado, mas que la espera de la
                    // interfaz. Se captura entonces.
                    let drawn = page_drawn(app, w);
                    if !drawn || !presented(app, w) {
                        self.wait_capture = Some((path, w, drawn, now + Duration::from_secs(60)));
                        return false;
                    }
                    if let Err(e) = capture(&app.windows[w].win, app.windows[w].gpu.as_ref(), &path) {
                        log(&self.base, &format!("captura {}: {e}", path.display()));
                    }
                }
                "capturar_ventana" => {
                    // Lo que compone Windows, sin repintar antes.
                    let path = self.path(rest);
                    if let Err(e) = capture(&app.windows[w].win, None, &path) {
                        log(&self.base, &format!("captura {}: {e}", path.display()));
                    }
                }
                "esperar_compuesta" => {
                    let secs = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_composed = Some((w, now + Duration::from_secs(secs)));
                    return false;
                }
                "memoria" => {
                    let path = self.path(rest);
                    let report = memory_report(app, rest);
                    let _ = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| f.write_all(report.as_bytes()));
                }
                "silenciar" => app.exec(el, w, Cmd::MuteTab(num(0) as usize)),
                // Anota si una pagina tiene la pantalla, de quien es y si el aviso esta a la
                // vista; y el alto del contenido, que dice si se ven las barras del navegador.
                "pantalla" => {
                    let path = self.path(rest);
                    let win = &app.windows[w];
                    let chrome = if win.layout.content_px.1 == 0 { "sin_barras" } else { "con_barras" };
                    let now = app.s.clock.now();
                    let said = |noticed: bool| if noticed { "con_aviso" } else { "sin_aviso" };
                    let mut line = match &win.page_fullscreen {
                        Some(f) => format!("pagina {} {} {chrome}", f.origin, said(f.noticed(now))),
                        None => format!("normal {chrome}"),
                    };
                    if let Some(l) = &win.page_lock {
                        line += &format!(" raton {} {}", l.origin, said(l.noticed(now)));
                    }
                    line.push('\n');
                    let _ = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| f.write_all(line.as_bytes()));
                }
                // La ventana flotante de un video: tamano, si reproduce y si ensena sus botones.
                "flotante" => {
                    let path = self.path(rest);
                    let line = app.floating.as_ref().map_or_else(|| "sin_flotante".into(), |f| f.describe()) + "\n";
                    let _ = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| f.write_all(line.as_bytes()));
                }
                "flotante_clic" => {
                    use crate::page_pip::Button;
                    let b = match rest {
                        "cerrar" => Button::Close,
                        "volver" => Button::Back,
                        _ => Button::Play,
                    };
                    app.click_floating(b);
                }
                "panel_medios" => {
                    let path = self.path(rest);
                    let line = panel_line(app) + "\n";
                    let _ = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| f.write_all(line.as_bytes()));
                }
                "esperar_panel" => {
                    self.wait_panel = Some((rest.to_string(), now + Duration::from_secs(60)));
                    return false;
                }
                "boton_medios" => {
                    use rsm_sys::window::PanelButton;
                    let b = match rest {
                        "play" => Some(PanelButton::Play),
                        "pause" => Some(PanelButton::Pause),
                        "stop" => Some(PanelButton::Stop),
                        "siguiente" => Some(PanelButton::Next),
                        "anterior" => Some(PanelButton::Previous),
                        _ => rest.strip_prefix("ir:").and_then(|ms| ms.parse().ok()).map(PanelButton::SeekTo),
                    };
                    if let Some(b) = b {
                        app.media_button(b);
                    }
                }
                "flotante_tamano" => {
                    if let Some(f) = &app.floating {
                        f.resize(num(0) as i32, num(1) as i32);
                    }
                }
                // Hasta que lleguen a la ventana flotante `n` fotogramas mas de su video.
                "esperar_flotante_cuadros" => {
                    let have = app.floating.as_ref().map_or(0, |f| f.frames);
                    self.wait_floating_frames = Some((have + u64::from(num(0).max(1.0) as u32), now + Duration::from_secs(60)));
                    return false;
                }
                "esperar_flotante_fin" => {
                    self.wait_floating_gone = Some(now + Duration::from_secs(60));
                    return false;
                }
                "flotante_capturar" => {
                    let path = self.path(rest);
                    if app.floating.is_some() {
                        app.floating_event(WindowEvent::RedrawRequested);
                        self.wait_floating = Some((path, now + Duration::from_secs(60)));
                        return false;
                    }
                }
                "menu" => {
                    let mut report = String::new();
                    for i in 0.. {
                        let entry = menu_entry(&app.windows[w], i);
                        if entry.is_empty() {
                            break;
                        }
                        report.push_str(&entry);
                        report.push('\n');
                    }
                    let path = self.path(rest);
                    let _ = std::fs::write(path, report);
                }
                "medios" => {
                    let path = self.path(rest);
                    let report = media_report(app, w);
                    let _ = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| f.write_all(report.as_bytes()));
                }
                // Evalua en el documento activo; el resultado o la excepcion van a su consola.
                "js" => {
                    if let Some(p) = app.windows[w].tab().page {
                        app.s.procs.test_eval(p, rest);
                    }
                }
                "consola" => {
                    let path = self.path(rest);
                    let lines = app.windows[w].tab().page.map(|p| app.s.procs.console(p)).unwrap_or_default();
                    let _ =
                        std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| lines.iter().try_for_each(|l| writeln!(f, "{l}")));
                }
                "pestanas" => {
                    // Las ventanas abiertas, como `describe_tabs`.
                    let path = self.path(rest);
                    let line = open_tabs(app);
                    let _ = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| writeln!(f, "{line}"));
                }
                "esperar_sesion" | "esperar_pestanas" => {
                    // `esperar_sesion <s> <pestanas>`: a que la sesion guardada sea esa.
                    // `esperar_pestanas <s> <pestanas>`: a que las ventanas abiertas sean esas.
                    let (secs, want) = rest.split_once(' ').unwrap_or(("180", rest));
                    let secs = secs.parse::<u64>().unwrap_or(180).clamp(1, 600);
                    self.wait_tabs = Some((want.to_string(), cmd == "esperar_pestanas", now + Duration::from_secs(secs)));
                    return false;
                }
                "informe" => {
                    let path = self.path(rest);
                    let t = app.s.first_paint.map_or(-1.0, |d| d.as_secs_f64() * 1000.0);
                    // Y el estado de cada pestana de la ventana (para diagnosticar una prueba que no acaba).
                    let mut out = format!("primer fotograma: {t:.1} ms desde el inicio del proceso\n");
                    for (i, tb) in app.windows[w].tabs.iter().enumerate() {
                        out += &format!(
                            "pestana {i}: vista={:?} cargando={} colgada={} pagina={:?} navegando={} dialogo={} frase={:?} enlace={:?} permiso={} ubicacion={} progreso={:.2} zoom={:.2} desde_carga={:?} titulo={:?}\n",
                            tb.view,
                            tb.loading,
                            tb.hung,
                            tb.page,
                            tb.nav.is_some(),
                            tb.dialog.is_some(),
                            tb.dialog.as_ref().map(|d| d.title(|_| true).join(" ")).unwrap_or_default(),
                            tb.hover_url.as_ref().map(|u| u.as_str()),
                            tb.permission.is_some(),
                            tb.locating,
                            tb.progress,
                            tb.zoom,
                            tb.load_start.elapsed(),
                            tb.title()
                        );
                    }
                    let _ = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| f.write_all(out.as_bytes()));
                }
                "gpu" => {
                    // Estado del proceso de GPU y como presenta cada ventana.
                    let path = self.path(rest);
                    let mut out = format!(
                        "estado {:?}\npid {:?}\nincognito {:?} {:?}\n",
                        app.s.procs.gpu.status(),
                        app.s.procs.gpu.pid(),
                        app.s.procs.gpu_incognito.status(),
                        app.s.procs.gpu_incognito.pid()
                    );
                    out.push_str(&format!("tiempo_ms {}\n", app.s.started.elapsed().as_millis()));
                    out.push_str(&format!("caidas {:?}\n", app.s.procs.gpu.crash_log()));
                    out.push_str(&format!("espera_gpu_max {}\n", app.s.procs.gpu.take_max_wait().max(app.s.procs.gpu_incognito.take_max_wait()).as_millis()));
                    out.push_str(&format!(
                        "bloqueo_max {}\nvideos_gpu {}\nvideo_gpu_paquetes_fotogramas_mostrados_perdidas {:?}\nvideo_gpu_fotogramas_por_pid {:?}\nvideo_gpu_error {}\n",
                        self.max_gap.as_millis(),
                        app.s.procs.media.gpu_players(),
                        app.s.procs.media.gpu_stats(),
                        app.s.procs.media.gpu_frames_by_pid(),
                        app.s.procs.media.gpu_last_error()
                    ));
                    out.push_str(&format!("flujos_gpu {} {}\n", app.s.procs.gpu.video_streams(), app.s.procs.gpu_incognito.video_streams()));
                    self.max_gap = Duration::ZERO;
                    out.push_str(&format!("superficies_fallidas {}\nsuperficie_enorme_pedida {:?}\n", self.surfaces_failed, self.huge_asked));
                    out.push_str(&format!("lienzos_gpu {}\n", gl_layers(app)));
                    for (i, win) in app.windows.iter().enumerate() {
                        let copy = win.gpu.as_ref().map_or(0, |g| g.copy_bytes());
                        out.push_str(&format!("pixeles {i} superficie {} copia {copy}\n", win.win.surface_bytes()));
                    }
                    out.push_str(&format!("presentaciones_lienzo {}\n", app.s.counts.gl_frames.get()));
                    out.push_str(&format!("pinturas_gdi {}\n", app.s.counts.gdi_frames.get()));
                    out.push_str(&format!("contextos_gl {}\n", app.s.procs.gpu.gl_contexts()));
                    out.push_str(&format!("colgadas {}\n", app.s.counts.hangs.get()));
                    for (i, win) in app.windows.iter().enumerate() {
                        let how = win.gpu.as_ref().map_or("gdi".to_string(), |g| format!("gpu {}", g.pid()));
                        out.push_str(&format!("ventana {i} {} {how}\n", if win.incognito { "incognito" } else { "normal" }));
                    }
                    let _ = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| f.write_all(out.as_bytes()));
                }
                "minimizar" | "restaurar" => {
                    // Sin activar ni quitar el foco. Los sucesos de la ventana se entregan al volver.
                    let win = &app.windows[w].win;
                    if cmd == "minimizar" {
                        win.minimize_without_activating();
                    } else {
                        win.show(false);
                    }
                    return false;
                }
                "esperar_pixeles" => {
                    // `esperar_pixeles gdi|gpu`: hasta que la ventana presente por ahi y tenga
                    // sus pixeles (el tope solo protege de una prueba colgada).
                    self.wait_pixels = Some((w, rest.trim() == "gpu", now + Duration::from_secs(180)));
                    return false;
                }
                "esperar_restaurada" => {
                    // Hasta que la ventana se pinte tras restaurarla, pinte o no su pagina.
                    self.wait_restored = Some((w, now + Duration::from_secs(180)));
                    return false;
                }
                "capturar_tal_cual" => {
                    // Lo que hay en la ventana, sin repintar antes.
                    let path = self.path(rest);
                    if let Err(e) = capture(&app.windows[w].win, app.windows[w].gpu.as_ref(), &path) {
                        log(&self.base, &format!("captura {}: {e}", path.display()));
                    }
                }
                "esperar_gdi" => {
                    // `esperar_gdi [s]`: hasta que alguna ventana se haya pintado por GDI desde la
                    // ultima `gpu_matar`.
                    let secs = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_gdi = Some(now + Duration::from_secs(secs));
                    return false;
                }
                "esperar_incognito_sin_gpu" => {
                    // `esperar_incognito_sin_gpu [s]`: hasta que el proceso de GPU de incognito se
                    // haya cerrado.
                    let secs = args.first().and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_incognito_off = Some(now + Duration::from_secs(secs));
                    return false;
                }
                "esperar_color" => {
                    // `esperar_color <rrggbb> <n> [s]`: hasta que la captura de la ventana tenga `n`
                    // pixeles de ese color.
                    let color = args.first().and_then(|a| u32::from_str_radix(a, 16).ok()).unwrap_or(0);
                    let [_, r, g, b] = color.to_be_bytes();
                    let n = args.get(1).and_then(|a| a.parse::<usize>().ok()).unwrap_or(1);
                    let secs = args.get(2).and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_color = Some((w, [r, g, b], n, now + Duration::from_secs(secs)));
                    return false;
                }
                "gpu_matar" => {
                    self.gdi_at_kill = app.s.counts.gdi_frames.get();
                    self.lost_at_kill = app.s.procs.media.gpu_stats()[3];
                    app.s.procs.gpu.crash_for_test();
                }
                "ajustes_cookies" => {
                    // Lo que la pagina de ajustes ofrece quitar, tras pintarla.
                    let path = self.path(rest);
                    app.windows[w].redraw();
                    app.window_event(el, w, WindowEvent::RedrawRequested);
                    let keys = app.windows[w].page_actions.iter().filter_map(|a| match a {
                        PageAction::RemoveCookieSetting(k) => Some(k.as_str()),
                        _ => None,
                    });
                    let line = keys.collect::<Vec<_>>().join(" | ");
                    let _ = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| writeln!(f, "{line}"));
                }
                "quitar_ajuste_cookies" => app.exec(el, w, Cmd::Page(PageAction::RemoveCookieSetting(rest.to_string()))),
                // `permiso_sitio camara permitir`: como haber contestado la pregunta del sitio a la
                // vista (camara y microfono todavia no la sacan).
                "permiso_sitio" => {
                    let (what, how) = rest.split_once(' ').unwrap_or((rest, "bloquear"));
                    let kind = match what {
                        "camara" => Some(PermissionKind::Camera),
                        "microfono" => Some(PermissionKind::Microphone),
                        "ubicacion" => Some(PermissionKind::Geolocation),
                        _ => None,
                    };
                    let origin = app.windows[w].tab().url().map(|u| u.origin().serialize());
                    if let (Some(kind), Some(origin)) = (kind, origin) {
                        let incognito = app.windows[w].incognito;
                        let (normal, private) = (&mut app.s.profile.settings, &mut app.s.incog_permissions);
                        app.s.profile.dirty_settings |= crate::permission_policy::remember(normal, private, incognito, &origin, kind as u32, how == "permitir");
                        app.sync_permissions();
                    }
                }
                #[cfg(feature = "pruebas")]
                "camaras" => app.s.procs.simulate_cameras(num(0) as u32),
                // `anillos_seguir`: guarda otra vista de lo que se esta captando.
                #[cfg(feature = "pruebas")]
                "anillos_seguir" => app.s.procs.watch_capture_rings(),
                // `anillos <archivo>`: anota las tramas escritas en cada anillo guardado, y si la
                // pestana activa lleva indicador.
                #[cfg(feature = "pruebas")]
                "anillos" => {
                    let written: Vec<String> = app.s.procs.watched_capture_rings().iter().map(u64::to_string).collect();
                    let shown = app.windows[w].tab().recording.is_some();
                    let line = format!("{} {}", if shown { "indicador" } else { "nada" }, written.join(" "));
                    let _ = std::fs::OpenOptions::new().create(true).append(true).open(self.path(rest)).and_then(|mut f| writeln!(f, "{line}"));
                }
                // `sitios_decididos <archivo>`: anota de cuantos sitios guarda algo el motor.
                #[cfg(feature = "pruebas")]
                "sitios_decididos" => {
                    let line = format!("{}", app.s.procs.decided_sites());
                    let _ = std::fs::OpenOptions::new().create(true).append(true).open(self.path(rest)).and_then(|mut f| writeln!(f, "{line}"));
                }
                // Como escribir el sitio en su campo de los ajustes y pulsar el boton.
                "regla_cookies" => {
                    let (site, how) = rest.split_once(' ').unwrap_or((rest, "bloquear"));
                    app.windows[w].page_ui.site = crate::ui::edit::TextEdit::new(site);
                    let rule = match how {
                        "permitir" => SiteRule::Allow,
                        "borrar" => SiteRule::ClearOnExit,
                        _ => SiteRule::Block,
                    };
                    app.exec(el, w, Cmd::Page(PageAction::AddSiteRule(rule)));
                }
                "guardar" => {
                    // Lo de la sesion, ya en disco (para cortarla despues).
                    app.save();
                    app.s.procs.cache.flush_wait();
                    let _ = app.s.normal.client.flush();
                }
                "salida" => self.leave.0 = rest != "cancelar",
                // La respuesta del proximo selector de archivos: rutas separadas por `|`
                // (relativas a la carpeta del guion); sin ninguna, se cancela.
                "elegir" => {
                    let paths = rest.split('|').map(str::trim).filter(|p| !p.is_empty()).map(|p| self.path(p)).collect();
                    app.s.test_files.push_back(paths);
                }
                "esperar_salida" => {
                    let secs = args.get(1).and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_leave = Some((num(0) as u32, now + Duration::from_secs(secs)));
                    return false;
                }
                "esperar_cache" => {
                    let secs = args.get(1).and_then(|a| a.parse::<u64>().ok()).unwrap_or(180).clamp(1, 600);
                    self.wait_cache = Some((num(0) as usize, now + Duration::from_secs(secs)));
                    return false;
                }
                "anotar_salidas" => self.leave_log = Some(self.path(rest)),
                "portapapeles" => {
                    let c = rsm_sys::window::clipboard::Contents { text: Some(rest.to_string()), ..Default::default() };
                    app.s.page_clipboard.write(c);
                }
                "portapapeles_ver" => {
                    let c = app.s.page_clipboard.read(true).unwrap_or_default();
                    let image = c.image.map(|i| format!("{}x{}", i.width, i.height));
                    let path = self.path(rest);
                    let line = format!("{:?} {:?} {:?}", c.text, c.html, image);
                    let _ = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| writeln!(f, "{line}"));
                }
                "salidas" => {
                    let path = self.path(rest);
                    let _ = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| writeln!(f, "{}", self.leave.1));
                }
                "titulo" => {
                    // Titulo de la pestana activa (las paginas de prueba dejan ahi su resultado).
                    let path = self.path(rest);
                    let t = app.windows[w].tab().title().to_string();
                    let _ = std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| writeln!(f, "{t}"));
                }
                "autorrelleno" => app.exec(el, w, Cmd::Autofill(num(0) as usize)),
                "contrasenas" => {
                    let (sub, arg) = rest.split_once(' ').unwrap_or((rest, ""));
                    let path = self.path(arg.trim());
                    if let Err(e) = passwords(app, el, w, sub, arg.trim(), &path) {
                        log(&self.base, &format!("contrasenas {sub}: {e}"));
                    }
                }
                "salir" => return true,
                other => log(&self.base, &format!("orden desconocida: {other}")),
            }
        }
        true
    }
}

/// Estados de la interfaz que el motor provisional no puede provocar (dialogos, permisos,
/// pagina que no responde), para revisarlos visualmente.
fn simulate(app: &mut App, w: usize, what: &str) {
    use rsm_protocol::DialogKind;
    let win = &mut app.windows[w];
    let page = win.tab().page.unwrap_or(0);
    let origin = win.tab().url().map(|u| u.origin()).unwrap_or_else(rsm_url::Origin::new_opaque);
    let kind = match what {
        "alerta" => Some(DialogKind::Alert),
        "confirmar" => Some(DialogKind::Confirm),
        "preguntar" => Some(DialogKind::Prompt),
        _ => None,
    };
    if let Some(kind) = kind {
        let message =
            "Mensaje de la página: ¿quieres continuar con la operación? Este texto es largo para comprobar que el diálogo ajusta las líneas.".to_string();
        let dialog = crate::app::tab::PageDialog::new(page, 1, kind, &message, origin.serialize(), "respuesta");
        win.tab_mut().dialog = Some(dialog.without_script(app.s.procs.page_doc(page)));
        win.focus = crate::app::window::Focus::Dialog;
    } else if what == "permiso" {
        win.tab_mut().permission = Some(crate::app::tab::PermissionPrompt { page, request: 1, kind: PermissionKind::Geolocation, origin, capture: None });
    } else if what == "bloqueo" {
        win.tab_mut().hung = true;
    }
    win.redraw();
}

/// Las ventanas abiertas, como [`describe_tabs`] y separadas por `|`.
fn open_tabs(app: &App) -> String {
    let windows = app.windows.iter().map(|x| {
        let tabs = x.tabs.iter().filter_map(|t| Some((t.url()?.as_str().to_string(), t.pinned)));
        format!("{}{}", if x.incognito { "incognito: " } else { "" }, describe_tabs(tabs, x.active))
    });
    windows.collect::<Vec<_>>().join(" | ")
}

/// Las pestanas de una ventana, cortas: de cada una su consulta (o el host si no tiene), con `^`
/// delante la fijada y `*` detras la activa.
fn describe_tabs(tabs: impl Iterator<Item = (String, bool)>, active: usize) -> String {
    let names = tabs.enumerate().map(|(i, (url, pinned))| {
        let name = rsm_url::Url::parse(&url).ok().and_then(|u| u.query().or(u.host_str()).map(str::to_string)).unwrap_or(url);
        format!("{}{name}{}", if pinned { "^" } else { "" }, if i == active { "*" } else { "" })
    });
    names.collect::<Vec<_>>().join(" ")
}

/// Ordenes del gestor de contrasenas: `reautenticar si|no`, `burbuja guardar|nunca|ahora_no`,
/// `exportar <archivo>`, `importar <archivo>`, `preferencia <direcciones|incognito|guardar> si|no`,
/// `direccion <nombre>|<calle>|<ciudad>|<cp>`, `abrir`, `direcciones` e `informe <archivo>`.
fn passwords(app: &mut App, el: &EventLoop, w: usize, sub: &str, arg: &str, path: &Path) -> Result<(), String> {
    use crate::passwords::store::{PREF_ADDRESSES, PREF_INCOGNITO, PREF_OFFER_SAVE};
    let a = &mut app.s.autofill;
    match sub {
        "reautenticar" => a.test_reauth = Some(arg == "si"),
        "burbuja" => {
            let k = match arg {
                "guardar" | "actualizar" => 0,
                "nunca" => 1,
                _ => 2,
            };
            app.exec(el, w, Cmd::PasswordBubble(k));
        }
        "exportar" => {
            if !app.export_passwords(w, path) {
                return Err("exportacion rechazada".into());
            }
        }
        "importar" => {
            if !app.import_passwords(path) {
                return Err("importacion fallida".into());
            }
        }
        "preferencia" => {
            let (name, on) = arg.split_once(' ').unwrap_or((arg, "si"));
            let bit = match name {
                "direcciones" => PREF_ADDRESSES,
                "incognito" => PREF_INCOGNITO,
                _ => PREF_OFFER_SAVE,
            };
            a.store.set_pref(bit, on == "si");
        }
        "direccion" => {
            let p: Vec<&str> = arg.split('|').collect();
            let get = |i: usize| p.get(i).map(|s| s.trim().to_string()).unwrap_or_default();
            a.addresses.add(crate::passwords::addresses::Address { name: get(0), street: get(1), city: get(2), postal_code: get(3), ..Default::default() });
        }
        "abrir" => app.exec(el, w, Cmd::Show(crate::app::tab::Internal::Passwords)),
        "direcciones" => app.exec(el, w, Cmd::Show(crate::app::tab::Internal::Addresses)),
        "informe" => {
            let mut out = String::new();
            for c in a.store.all() {
                out.push_str(&format!("credencial {} {} longitud={}\n", c.origin, c.username, c.password.chars().count()));
            }
            for o in a.store.never_list() {
                out.push_str(&format!("nunca {o}\n"));
            }
            let tab = app.windows[w].tab().id;
            if let Some(sg) = a.suggest.as_ref().filter(|x| x.tab == tab) {
                out.push_str(&format!("sugerencias {:?} {}\n", sg.field.role, sg.items.len()));
            }
            if let Some(b) = a.bubbles.get(&tab) {
                out.push_str(&format!("burbuja {}\n", if matches!(b, crate::passwords::Offer::Update { .. }) { "actualizar" } else { "guardar" }));
            }
            for l in a.log.drain(..) {
                out.push_str(&format!("evento {l}\n"));
            }
            std::fs::OpenOptions::new().create(true).append(true).open(path).and_then(|mut f| f.write_all(out.as_bytes())).map_err(|e| e.to_string())?;
        }
        other => return Err(format!("desconocida: {other}")),
    }
    app.windows[w].redraw();
    Ok(())
}

/// La pestana activa de la ventana `w`, si muestra una pagina web, ya pinto en su superficie
/// actual (sin pagina, o con otra vista, no hay que esperar a nada).
// Lienzos WebGL que el proceso de GPU compone en la pestana activa de las ventanas que presentan
/// por el.
fn gl_layers(app: &App) -> usize {
    app.windows.iter().filter(|w| w.gpu.is_some()).filter_map(|w| w.tab().page).map(|p| app.s.procs.gl_layers(p).len()).sum()
}

fn page_drawn(app: &App, w: usize) -> bool {
    let x = &app.windows[w];
    match x.tab().page {
        Some(p) if matches!(x.tab().view, crate::app::tab::View::Web) => app.s.procs.drawn(p),
        _ => true,
    }
}

/// Lo ultimo que se pinto en la ventana ya se ve: por GDI en el acto; por GPU, cuando su proceso
/// confirma la presentacion.
fn presented(app: &App, w: usize) -> bool {
    app.windows[w].gpu.as_ref().is_none_or(|g| g.up_to_date())
}

/// Cada ventana ya presenta por su proceso de GPU, o este no esta (apagado o no disponible).
fn gpu_settled(app: &App) -> bool {
    use crate::host::gpu::GpuStatus;
    app.windows.iter().all(|w| match w.gpu_host(&app.s).status() {
        GpuStatus::Running(_) => w.gpu.is_some(),
        GpuStatus::Idle => false,
        GpuStatus::Starting => false,
        GpuStatus::Off | GpuStatus::Unavailable(_) => true,
    })
}

fn log(base: &Path, msg: &str) {
    let _ = std::fs::OpenOptions::new().create(true).append(true).open(base.join("prueba.log")).and_then(|mut f| writeln!(f, "{msg}"));
}

/// Memoria del navegador y de cada renderer.
pub fn memory_report(app: &App, label: &str) -> String {
    let own = rsm_sys::process::current_memory_usage().ok();
    let tabs: usize = app.windows.iter().map(|w| w.tabs.len()).sum();
    let mut s = format!(
        "[{}] pestanas={tabs} navegador: privada={:.1} MB, conjunto de trabajo={:.1} MB\n",
        label,
        own.as_ref().map_or(0.0, |m| m.private_bytes as f64 / 1048576.0),
        own.as_ref().map_or(0.0, |m| m.working_set as f64 / 1048576.0)
    );
    let mut total = own.as_ref().map_or(0, |m| m.private_bytes);
    for p in app.s.procs.memory_report() {
        total += p.private_bytes;
        s.push_str(&format!(
            "  renderer pid={} sitio={} paginas={}: privada={:.1} MB, conjunto de trabajo={:.1} MB\n",
            p.pid,
            p.site,
            p.pages,
            p.private_bytes as f64 / 1048576.0,
            p.working_set as f64 / 1048576.0
        ));
    }
    s.push_str(&format!("  indexeddb cargado={:.1} MB\n", app.s.procs.idb.memory() as f64 / 1048576.0));
    s.push_str(&format!("  total privada={:.1} MB\n", total as f64 / 1048576.0));
    s
}

/// La entrada `i` del menu abierto: su orden y su estado; vacia, no hay tantas.
fn menu_entry(win: &BrowserWindow, i: usize) -> String {
    let Some(Overlay::Menu(menu)) = &win.overlay else { return String::new() };
    let line = |x: &MenuItem| format!("{:?} marcada={} activa={}", x.cmd, x.checked, x.enabled);
    menu.items.get(i).map(line).unwrap_or_default()
}

/// Reproductores de la pestana activa y procesos de medios.
fn media_report(app: &App, w: usize) -> String {
    let win = &app.windows[w];
    let tab = win.tab();
    let mut s = format!("pestana: suena={} silenciada={}\n", tab.audible, tab.muted);
    for m in tab.page.map(|p| app.s.procs.media.meters(p)).unwrap_or_default() {
        s.push_str(&format!(
            "  reloj={:.3} s, muestras={}, energia media={:.6}, energia al dispositivo={:.6}, dispositivo abierto={}\n",
            m.clock, m.samples, m.mean_energy, m.device_energy, m.device_open
        ));
    }
    for (pid, private, ws) in app.s.procs.media.processes() {
        s.push_str(&format!(
            "  proceso de medios pid={pid}: privada={:.1} MB, conjunto de trabajo={:.1} MB\n",
            private as f64 / 1048576.0,
            ws as f64 / 1048576.0
        ));
    }
    s
}

/// Lo que muestra una ventana: por GPU, lo ultimo que presento su proceso (leido de su cadena de
/// intercambio: no depende de que Windows componga la ventana); por GDI (`gpu` es `None`), la
/// ventana.
fn shown(win: &rsm_sys::window::Window, gpu: Option<&GpuWindow>) -> std::io::Result<Image> {
    match gpu {
        // El binario publicado no puede leer de su proceso de GPU: captura la ventana.
        #[cfg(feature = "pruebas")]
        Some(gpu) => presented_image(gpu),
        _ => win.capture(),
    }
}

/// Lo ultimo presentado, como imagen.
#[cfg(feature = "pruebas")]
fn presented_image(gpu: &GpuWindow) -> std::io::Result<Image> {
    let (width, height, bgra) = gpu.read_back()?;
    // La superficie es opaca: su alfa no se ve.
    let pixels = bgra.as_chunks::<4>().0.iter().map(|&[b, g, r, _]| u32::from_le_bytes([b, g, r, 0xFF])).collect();
    Ok(Image { width, height, pixels })
}

/// Windows compone en la ventana lo que presento la GPU (con un margen: 1 % de pixeles distintos).
fn composed(win: &rsm_sys::window::Window, gpu: &GpuWindow) -> bool {
    let (Ok(window), Ok(presented)) = (win.capture(), shown(win, Some(gpu))) else { return false };
    let differ = |(a, b): &(&u32, &u32)| a.to_le_bytes().iter().zip(b.to_le_bytes()).take(3).any(|(a, b)| a.abs_diff(b) > 16);
    (window.width, window.height) == (presented.width, presented.height)
        && window.pixels.iter().zip(&presented.pixels).filter(differ).count() * 100 <= presented.pixels.len()
}

/// Pixeles de la captura de `win` de color `rgb`, con 50 de margen en cada canal (la captura de una
/// ventana por GPU no siempre da el valor exacto).
fn pixels_of(win: &rsm_sys::window::Window, gpu: Option<&GpuWindow>, rgb: [u8; 3]) -> usize {
    let near = |p: &u32| {
        let [b, g, r, _] = p.to_le_bytes();
        [r, g, b].iter().zip(rgb).all(|(a, want)| a.abs_diff(want) <= 50)
    };
    shown(win, gpu).map_or(0, |img| img.pixels.iter().filter(|p| near(p)).count())
}

fn capture(win: &rsm_sys::window::Window, gpu: Option<&GpuWindow>, path: &Path) -> Result<(), String> {
    let img = shown(win, gpu).map_err(|e| e.to_string())?;
    let mut rgba = Vec::with_capacity(img.pixels.len() * 4);
    for p in &img.pixels {
        let [b, g, r, _] = p.to_le_bytes();
        rgba.extend_from_slice(&[r, g, b, 255]);
    }
    let png = rsm_image::encode_png(img.width, img.height, &rgba, rsm_image::PixelFormat::Straight).map_err(|e| format!("{e:?}"))?;
    std::fs::write(path, png).map_err(|e| e.to_string())
}

fn parse_key(s: &str) -> (u16, Modifiers) {
    let mut m = Modifiers::default();
    let mut key = 0u16;
    for part in s.trim().to_ascii_lowercase().split('+') {
        match part {
            "ctrl" => m.ctrl = true,
            "shift" | "mayus" => m.shift = true,
            "alt" => m.alt = true,
            "enter" | "intro" => key = vk::RETURN,
            "escape" | "esc" => key = vk::ESCAPE,
            "tab" => key = vk::TAB,
            "space" | "espacio" => key = vk::SPACE,
            "left" | "izquierda" => key = vk::LEFT,
            "right" | "derecha" => key = vk::RIGHT,
            "up" | "arriba" => key = vk::UP,
            "down" | "abajo" => key = vk::DOWN,
            "home" | "inicio" => key = vk::HOME,
            "end" | "fin" => key = vk::END,
            "pageup" => key = vk::PAGE_UP,
            "pagedown" => key = vk::PAGE_DOWN,
            "delete" | "supr" => key = vk::DELETE,
            "back" | "retroceso" => key = vk::BACK,
            "plus" | "mas" => key = 0xBB,
            "minus" | "menos" => key = 0xBD,
            "medios_siguiente" => key = 0xB0,
            "medios_anterior" => key = 0xB1,
            "medios_stop" => key = 0xB2,
            "medios_play" => key = 0xB3,
            f if f.len() >= 2 && f.starts_with('f') && f[1..].parse::<u16>().is_ok() => key = vk::F1 + f[1..].parse::<u16>().unwrap_or(1) - 1,
            c if c.len() == 1 => key = c.as_bytes()[0].to_ascii_uppercase() as u16,
            _ => {}
        }
    }
    (key, m)
}

/// Lo que ensenaria el panel multimedia de Windows, en una linea.
fn panel_line(app: &App) -> String {
    match app.media_panel() {
        Some((window, p, _)) => format!(
            "panel ventana={window} titulo=\"{}\" artista=\"{}\" album=\"{}\" reproduciendo={} siguiente={} anterior={} saltar={} duracion={} velocidad={} posicion={}",
            p.title, p.artist, p.album, p.playing, p.next, p.previous, p.seek, p.duration_ms, p.rate_milli, p.position_ms
        ),
        None => "sin_panel".into(),
    }
}

#[cfg(test)]
mod tests {
    use super::parse_key;
    use rsm_sys::window::vk;

    /// Sin `--registro-red=` o fuera del modo de prueba no hay registro ni archivo.
    #[test]
    fn net_log_only_with_option_in_test_mode() {
        let dir = std::env::temp_dir().join(format!("rsm-registro-red-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let file = dir.join("red.jsonl");
        let arg = format!("--registro-red={}", file.display());
        let script = format!("--prueba={}", dir.join("guion.txt").display());
        let args = |a: &[&str]| crate::app::parse_args(&a.iter().map(|s| s.to_string()).collect::<Vec<_>>());

        assert!(super::net_log(&args(&[&script])).is_none());
        assert!(super::net_log(&args(&[&arg])).is_none(), "fuera del modo de prueba");
        assert!(!file.exists(), "sin la opcion en modo de prueba no se crea nada");
        assert!(crate::host::HostConfig::default().net_log.is_none());

        assert!(super::net_log(&args(&[&script, &arg])).is_some());
        assert!(file.exists());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn keys() {
        let (k, m) = parse_key("ctrl+shift+n");
        assert_eq!(k, 0x4E);
        assert!(m.ctrl && m.shift && !m.alt);
        assert_eq!(parse_key("f5").0, 0x74);
        assert_eq!(parse_key("alt+left").0, vk::LEFT);
    }
}
