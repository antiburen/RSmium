//! En modo de prueba el navegador no arranca sin un perfil propio ni con un argumento que no
//! conoce: no cae en el perfil por defecto ni crea nada en el. La carpeta de usuario de los
//! procesos de estas pruebas es una temporal, y antes de arrancar nada se comprueba que el perfil
//! por defecto cae dentro de ella.

#![forbid(unsafe_code)]

use rsm_sys::sandbox;
use rsmium::app::Options;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Instant;

const HOME: &str = "RSM_PRUEBA_CARPETA_USUARIO";
const SCRIPT: &str = "RSM_PRUEBA_GUION";

struct Sandboxed {
    dir: PathBuf,
    home: PathBuf,
}

impl Sandboxed {
    fn new(name: &str) -> Sandboxed {
        let dir = std::env::temp_dir().join(format!("rsm-ordenes-{name}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let home = dir.join("usuario");
        std::fs::create_dir_all(home.join("AppData").join("Local")).unwrap();
        std::fs::write(dir.join("guion.txt"), "salir\n").unwrap();
        Sandboxed { dir, home }
    }

    #[allow(clippy::disallowed_methods)]
    fn command(&self, exe: &Path) -> Command {
        let mut c = Command::new(exe);
        // `LOCALAPPDATA` no mueve la carpeta que da el sistema; `USERPROFILE` si.
        c.env("USERPROFILE", &self.home).env("LOCALAPPDATA", self.home.join("AppData").join("Local")).env(HOME, &self.home);
        c
    }

    /// Este binario, haciendo de proceso con la carpeta de usuario temporal.
    fn itself(&self) -> Command {
        let mut c = self.command(&std::env::current_exe().unwrap());
        c.args(["default_profile_entry", "--exact", "--test-threads=1", "-q"]);
        c
    }

    fn script(&self) -> String {
        format!("--prueba={}", self.dir.join("guion.txt").display())
    }

    /// Todo lo que hay en la carpeta de usuario, aparte de las dos que se crean vacias.
    fn written(&self) -> Vec<PathBuf> {
        let mut found = Vec::new();
        let mut pending = vec![self.home.join("AppData").join("Local")];
        while let Some(d) = pending.pop() {
            for e in std::fs::read_dir(d).unwrap().flatten() {
                if e.path().is_dir() {
                    pending.push(e.path());
                }
                found.push(e.path());
            }
        }
        found
    }
}

/// Sin `HOME` no hace nada. Con el, comprueba donde cae el perfil por defecto y, con `SCRIPT`,
/// arranca el navegador con guion y sin perfil.
#[test]
fn default_profile_entry() {
    let Some(home) = std::env::var_os(HOME) else { return };
    let default = rsmium::profile::default_dir().expect("perfil por defecto");
    assert!(default.starts_with(&home), "el perfil por defecto no cae en la carpeta temporal");
    if let Some(script) = std::env::var_os(SCRIPT) {
        let opts = Options { test_script: Some(script.into()), no_gpu: true, window_size: Some((600, 400)), ..Options::default() };
        std::process::exit(rsmium::app::run(opts, Instant::now()));
    }
}

#[test]
fn test_mode_never_falls_back_to_the_default_profile() {
    if sandbox::is_sandboxed_child() {
        return;
    }
    let s = Sandboxed::new("sin-perfil");
    assert!(s.itself().status().unwrap().success(), "sin esto no se arranca nada");
    let exe = Path::new(env!("CARGO_BIN_EXE_rsmium"));
    let own = format!("--perfil={}", s.dir.join("perfil").display());
    let script = s.script();
    let refused: [(&[&str], &str); 3] =
        [(&[&script], "--perfil="), (&[&script, "--profile=x"], "--profile=x"), (&[&own, &script, "--profile=x"], "--profile=x")];
    for (args, said) in refused {
        let out = s.command(exe).args(args).output().unwrap();
        let err = String::from_utf8_lossy(&out.stderr);
        assert_eq!(out.status.code(), Some(2), "{args:?}: {err}");
        assert!(err.contains(said), "{args:?}: {err}");
        assert_eq!(s.written(), Vec::<PathBuf>::new(), "{args:?}");
    }
    assert!(!s.dir.join("perfil").exists(), "rechazado no crea tampoco el que se dijo");
    // El mismo arranque dentro del proceso, como lo hacen las pruebas.
    let status = s.itself().env(SCRIPT, s.dir.join("guion.txt")).status().unwrap();
    assert_eq!(status.code(), Some(2));
    assert_eq!(s.written(), Vec::<PathBuf>::new());
    // Con perfil propio arranca, y en el de siempre no deja nada.
    assert!(s.command(exe).args([&own, &script, "--sin-gpu"]).status().unwrap().success());
    assert!(s.dir.join("perfil").is_dir());
    assert!(!s.home.join("AppData").join("Local").join("RSmium").exists());
    let _ = std::fs::remove_dir_all(&s.dir);
}
