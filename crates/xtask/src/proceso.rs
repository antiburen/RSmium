//! Raiz del workspace y ejecucion de `cargo` y otras herramientas.

use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::time::Instant;

/// Raiz del workspace: la primera carpeta hacia arriba con un `Cargo.toml` que declare `[workspace]`.
pub fn raiz() -> PathBuf {
    let mut d = std::env::current_dir().unwrap_or_else(|_| PathBuf::from("."));
    loop {
        if std::fs::read_to_string(d.join("Cargo.toml")).is_ok_and(|t| t.lines().any(|l| l.trim() == "[workspace]")) {
            return d;
        }
        if !d.pop() {
            return PathBuf::from(env!("CARGO_MANIFEST_DIR")).join("..").join("..");
        }
    }
}

/// Un programa del sistema. Aqui no hay renderers ni handles que heredar: son herramientas de
/// desarrollo (cargo, rustfmt) que corren fuera del navegador.
#[expect(clippy::disallowed_methods, reason = "herramienta de desarrollo, no lanza procesos del navegador")]
pub fn programa(p: &str) -> Command {
    Command::new(p)
}

pub fn cargo(raiz: &Path) -> Command {
    let mut c = programa(&std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
    c.current_dir(raiz);
    c
}

/// Ejecuta mostrando la salida en la terminal. Devuelve si acabo bien y cuanto tardo.
pub fn ejecutar(nombre: &str, c: &mut Command) -> (bool, f64) {
    eprintln!("==> {nombre}");
    let t = Instant::now();
    let ok = c.stdin(Stdio::null()).status().is_ok_and(|s| s.success());
    let s = t.elapsed().as_secs_f64();
    eprintln!("<== {nombre}: {} en {s:.1} s", if ok { "bien" } else { "FALLO" });
    (ok, s)
}

/// Ejecuta capturando la salida (stdout y stderr juntas).
pub fn capturar(c: &mut Command) -> (bool, String) {
    match c.stdin(Stdio::null()).output() {
        Ok(o) => {
            let mut s = String::from_utf8_lossy(&o.stdout).into_owned();
            s.push_str(&String::from_utf8_lossy(&o.stderr));
            (o.status.success(), s)
        }
        Err(e) => (false, format!("no se pudo ejecutar: {e}")),
    }
}

/// Ruta relativa a la raiz con `/`, o la ruta tal cual si no cuelga de ella.
pub fn relativa(raiz: &Path, p: &str) -> String {
    let p = p.trim().trim_start_matches(r"\\?\").replace('\\', "/");
    let r = raiz.to_string_lossy().trim_start_matches(r"\\?\").replace('\\', "/");
    let r = r.trim_end_matches('/');
    match (p.get(..r.len()), p.get(r.len()..)) {
        (Some(a), Some(b)) if a.eq_ignore_ascii_case(r) && b.starts_with('/') => b[1..].to_string(),
        _ => p,
    }
}

/// Carpeta de datos locales de las herramientas (historial, medidas): dentro de la de compilacion,
/// fuera del repositorio. `CARGO_TARGET_DIR` o `target/` de la raiz.
pub fn datos_locales(raiz: &Path) -> std::path::PathBuf {
    let t = std::env::var_os("CARGO_TARGET_DIR").map(std::path::PathBuf::from).unwrap_or_else(|| raiz.join("target"));
    let t = if t.is_absolute() { t } else { raiz.join(t) };
    t.join("rsm-xtask")
}
