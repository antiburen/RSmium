//! La linea de ordenes cuando pide algo de pruebas, de medida o de diagnostico: hace falta decir el
//! perfil y que se entienda todo lo pedido. Un argumento mal escrito no puede acabar escribiendo en
//! el perfil de quien usa el equipo.

use std::path::PathBuf;
use std::time::Duration;

/// Opciones de linea de ordenes.
#[derive(Default, Clone, Debug)]
pub struct Options {
    pub profile_dir: Option<PathBuf>,
    pub custom_profile: bool,
    pub test_script: Option<PathBuf>,
    pub scale: Option<f32>,
    pub incognito: bool,
    pub urls: Vec<String>,
    pub log_console: bool,
    /// `--lang=en|es`: idioma de la interfaz en esta sesion, por encima del ajuste y de Windows.
    pub lang: Option<rsm_strings::Lang>,
    pub window_size: Option<(u32, u32)>,
    /// Sin proceso de GPU en esta sesion, se diga lo que se diga en la configuracion.
    pub no_gpu: bool,
    /// Pruebas que ejecutan la aplicacion dentro de su propio binario: como relanzarlo para
    /// cada clase de proceso aislado.
    pub child_launch: Option<ChildLaunch>,
    /// Pruebas: comportamiento del proceso de GPU (ver [`crate::gpu::ENV_TEST`]) y fabricante
    /// que se anade a la lista de bloqueo.
    pub gpu_test: Option<String>,
    pub gpu_block_vendor: Option<u32>,
    /// Pruebas: CPU que puede gastar el arranque del proceso de GPU (por omision, la de siempre).
    pub gpu_start_cpu: Option<Duration>,
    /// Pruebas: cuanto cuentan las caidas de la GPU para desactivarla (por omision, lo de siempre).
    pub gpu_crash_window: Option<Duration>,
    /// Pruebas: cuanto se espera a que la pagina confirme la entrada antes de comprobar si
    /// responde (por omision, lo de siempre).
    pub input_hang_timeout: Option<Duration>,
    /// `--sin-webgl2`: desactiva WebGL 2 (`getContext('webgl2')` da null).
    pub no_webgl2: bool,
    /// Pruebas: variables de entorno de mas para los renderers.
    pub renderer_env: Vec<(std::ffi::OsString, std::ffi::OsString)>,
    /// Pruebas (con la caracteristica `pruebas`): los primeros lanzamientos de renderers que
    /// fallan con un error que el aislamiento no reconoce como pasajero.
    pub renderer_launch_failures: u32,
    /// Pruebas: este arranque, aun con guion, le pasa lo pedido al navegador que ya tenga el
    /// perfil.
    pub handoff_in_test: bool,
    /// Pruebas: lo que responde el usuario si el perfil esta ocupado (cerrar el navegador colgado,
    /// reintentar). Con guion nunca se ensena el aviso: sin esto, no.
    pub profile_answer: Option<bool>,
    /// `--ua=chrome|propio|minimo` (oculta, para medir): agente de usuario de la red y de las
    /// paginas. Sin ella, el de siempre.
    pub user_agent: Option<crate::identity::UaVariant>,
    /// `--window-chrome=si|no` (oculta, para medir): `window.chrome` vacio o ausente.
    pub window_chrome: Option<bool>,
    /// `--client-hints=rsmium|rsmium-chromium` (oculta, para medir): `Sec-CH-UA*` y
    /// `navigator.userAgentData` con esas marcas. Sin ella, las que van con el agente de usuario
    /// ([`crate::identity::default_client_hints`]).
    pub client_hints: Option<crate::identity::ClientHints>,
    /// `--registro-red=<archivo>`: registro de red de diagnostico, solo con `--prueba=`
    /// (ver [`crate::testmode::net_log`]).
    pub net_log: Option<PathBuf>,
    /// `--client-hints=no` (oculta, para medir): sin Client Hints.
    pub no_client_hints: bool,
}

impl Options {
    /// Client Hints que se anuncian: las pedidas, ninguna con `--client-hints=no` o las del agente.
    pub fn effective_client_hints(&self) -> Option<crate::identity::ClientHints> {
        if self.no_client_hints { None } else { self.client_hints.or_else(|| crate::identity::default_client_hints(self.user_agent)) }
    }
}

/// Argumentos con los que se relanza el binario para cada clase de proceso aislado.
#[derive(Clone, Debug, Default)]
pub struct ChildLaunch {
    pub renderer: Vec<std::ffi::OsString>,
    pub media: Vec<std::ffi::OsString>,
    pub gpu: Vec<std::ffi::OsString>,
}

pub fn parse_args(args: &[String]) -> Options {
    let mut o = Options::default();
    for a in args {
        if let Some(v) = a.strip_prefix("--perfil=") {
            o.profile_dir = Some(PathBuf::from(v));
            o.custom_profile = true;
        } else if let Some(v) = a.strip_prefix("--prueba=") {
            o.test_script = Some(PathBuf::from(v));
        } else if let Some(v) = a.strip_prefix("--escala=") {
            o.scale = v.parse::<f32>().ok().filter(|s| (0.5..=4.0).contains(s));
        } else if let Some(v) = a.strip_prefix("--tamano=") {
            o.window_size = v.split_once('x').and_then(|(w, h)| Some((w.parse().ok()?, h.parse().ok()?)));
        } else if let Some(v) = a.strip_prefix("--lang=") {
            o.lang = rsm_strings::Lang::parse(v);
        } else if a == "--incognito" {
            o.incognito = true;
        } else if a == "--sin-gpu" {
            o.no_gpu = true;
        } else if a == "--sin-webgl2" {
            o.no_webgl2 = true;
        } else if let Some(v) = a.strip_prefix("--ua=") {
            o.user_agent = crate::identity::UaVariant::parse(v);
        } else if let Some(v) = a.strip_prefix("--client-hints=") {
            o.client_hints = crate::identity::ClientHints::parse(v);
            o.no_client_hints = v == "no";
        } else if let Some(v) = a.strip_prefix("--window-chrome=") {
            o.window_chrome = match v {
                "si" => Some(true),
                "no" => Some(false),
                _ => None,
            };
        } else if let Some(v) = a.strip_prefix("--registro-red=") {
            o.net_log = Some(PathBuf::from(v));
        } else if a == "--consola" {
            o.log_console = true;
        } else if a == "--perfil-js" {
            // Diagnostico: perfil por funcion de JS en los renderers (`__rsmPerfilJs()`).
            o.renderer_env.push(("RSM_JS_PERFIL".into(), "1".into()));
        } else if !a.starts_with("--") {
            o.urls.push(a.clone());
        }
    }
    o
}

/// Codigo de salida del arranque que se rechaza.
pub(crate) const REFUSED: i32 = 2;

pub(crate) const NO_PROFILE: &str = "rsmium: en modo de prueba hace falta --perfil=<carpeta>; el perfil por defecto no se usa";

/// Opciones solo de pruebas, de medida o de diagnostico.
const FOR_TESTS: [&str; 6] = ["--prueba", "--registro-red", "--ua", "--client-hints", "--window-chrome", "--perfil-js"];
/// Las que se entienden (ver [`crate::app::parse_args`]): con `=valor` y sin el. Una que falte aqui
/// se rechaza en modo de prueba.
const WITH_VALUE: [&str; 9] = ["--perfil", "--prueba", "--escala", "--tamano", "--lang", "--ua", "--client-hints", "--window-chrome", "--registro-red"];
const ALONE: [&str; 5] = ["--incognito", "--sin-gpu", "--sin-webgl2", "--consola", "--perfil-js"];

/// Por que no se arranca con estos argumentos; `None` si se puede. Sin ninguna opcion de pruebas
/// no se rechaza nada: Windows y otros programas pasan argumentos que no se conocen.
pub(crate) fn refusal(args: &[String]) -> Option<String> {
    let name = |a: &str| a.split_once('=').map_or(a.len(), |(n, _)| n.len());
    if !args.iter().any(|a| FOR_TESTS.contains(&&a[..name(a)])) {
        return None;
    }
    let known = |a: &String| match a.split_once('=') {
        Some((n, _)) => WITH_VALUE.contains(&n),
        None => ALONE.contains(&a.as_str()),
    };
    if let Some(a) = args.iter().find(|a| a.starts_with('-') && !known(a)) {
        return Some(format!("rsmium: argumento desconocido en modo de prueba: {a}"));
    }
    let profile = args.iter().any(|a| a.strip_prefix("--perfil=").is_some_and(|v| !v.is_empty()));
    (!profile).then(|| NO_PROFILE.into())
}

/// Lo mismo para quien arranca dentro del proceso: con guion y sin decir el perfil, no.
pub(crate) fn without_profile(opts: &Options) -> Option<i32> {
    (opts.test_script.is_some() && opts.profile_dir.is_none()).then(|| {
        eprintln!("{NO_PROFILE}");
        REFUSED
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    fn said(args: &[&str]) -> Option<String> {
        refusal(&args.iter().map(|a| a.to_string()).collect::<Vec<_>>())
    }

    #[test]
    fn asking_for_anything_of_the_tests_needs_a_profile_and_no_unknown_argument() {
        for alone in ["--prueba=g.txt", "--ua=chrome", "--client-hints=no", "--window-chrome=si", "--perfil-js", "--registro-red=r"] {
            assert_eq!(said(&[alone]).as_deref(), Some(NO_PROFILE), "{alone}");
            assert_eq!(said(&["--perfil=p", alone]), None, "{alone}");
        }
        assert_eq!(said(&["--prueba=g.txt", "--perfil="]).as_deref(), Some(NO_PROFILE));
        for wrong in ["--profile=p", "--perfil", "-perfil=p", "--prueba", "--incognito=si"] {
            let why = said(&["--perfil=p", "--prueba=g.txt", wrong]).unwrap_or_default();
            assert!(why.ends_with(wrong), "{wrong}: {why}");
        }
        // Sin `=` sigue siendo pedir una prueba, y el guion no se toma por una direccion.
        assert!(said(&["--prueba", "g.txt"]).is_some());
        let all = ["--perfil=p", "--prueba=g", "--escala=1", "--tamano=8x8", "--lang=es", "--incognito", "--sin-gpu", "--sin-webgl2"];
        assert_eq!(said(&[&all[..], &["--consola", "http://127.0.0.1/"]].concat()), None);
        // Fuera del modo de prueba, como siempre.
        assert_eq!(said(&["--profile=p", "--single-argument", "-x", "--perfil", "--incognito"]), None);
    }
}
