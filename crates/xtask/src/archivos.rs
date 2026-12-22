//! Recorrido de los archivos del repositorio con las reglas de `.gitignore` (sin usar git).
//!
//! Se respetan los `.gitignore` de cada carpeta y `info/exclude` del repositorio, y nunca se
//! entra en `.git` ni en carpetas de compilacion (`target`, `target-*`). El resultado aproxima "los archivos
//! versionados" sin llamar a git: lo que git ignora tampoco se mira aqui.

use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
struct Regla {
    patron: String,
    negada: bool,
    solo_carpetas: bool,
    /// Con `/` en medio o al principio: relativa a la carpeta del `.gitignore`.
    anclada: bool,
    /// Carpeta (relativa a la raiz, con `/` final o vacia) donde se declaro.
    base: String,
}

#[derive(Debug, Default, Clone)]
pub struct Ignorados {
    reglas: Vec<Regla>,
}

impl Ignorados {
    pub fn anadir(&mut self, texto: &str, base: &str) {
        for l in texto.lines() {
            let l = l.trim_end();
            if l.is_empty() || l.starts_with('#') {
                continue;
            }
            let (negada, l) = match l.strip_prefix('!') {
                Some(r) => (true, r),
                None => (false, l),
            };
            let (solo_carpetas, l) = match l.strip_suffix('/') {
                Some(r) => (true, r),
                None => (false, l),
            };
            let anclada = l.contains('/');
            let patron = l.trim_start_matches('/').to_string();
            if patron.is_empty() {
                continue;
            }
            self.reglas.push(Regla { patron, negada, solo_carpetas, anclada, base: base.to_string() });
        }
    }

    /// `ruta`: relativa a la raiz, con `/`.
    pub fn ignorado(&self, ruta: &str, es_carpeta: bool) -> bool {
        let mut ign = false;
        for r in &self.reglas {
            if r.solo_carpetas && !es_carpeta {
                continue;
            }
            let Some(rel) = ruta.strip_prefix(&r.base) else { continue };
            let coincide = if r.anclada {
                glob(&r.patron, rel)
            } else {
                let nombre = rel.rsplit('/').next().unwrap_or(rel);
                glob(&r.patron, nombre)
            };
            if coincide {
                ign = !r.negada;
            }
        }
        ign
    }
}

/// Comodines de gitignore: `*` y `?` no cruzan `/`; `**` si.
pub fn glob(p: &str, s: &str) -> bool {
    let (p, s) = (p.as_bytes(), s.as_bytes());
    fn rec(p: &[u8], s: &[u8]) -> bool {
        match p.first() {
            None => s.is_empty(),
            Some(b'*') if p.get(1) == Some(&b'*') => {
                let resto = if p.get(2) == Some(&b'/') { &p[3..] } else { &p[2..] };
                (0..=s.len()).any(|i| (i == 0 || s[i - 1] == b'/' || p.get(2) != Some(&b'/')) && rec(resto, &s[i..]))
            }
            Some(b'*') => (0..=s.len()).take_while(|&i| i == 0 || s[i - 1] != b'/').any(|i| rec(&p[1..], &s[i..])),
            Some(b'?') => !s.is_empty() && s[0] != b'/' && rec(&p[1..], &s[1..]),
            Some(c) => !s.is_empty() && s[0] == *c && rec(&p[1..], &s[1..]),
        }
    }
    rec(p, s)
}

/// Lee `info/exclude` del repositorio, tambien desde una copia de trabajo adicional (`.git` archivo).
fn exclude_del_repositorio(raiz: &Path) -> Option<String> {
    let git = raiz.join(".git");
    let dir = if git.is_dir() {
        git
    } else {
        let t = std::fs::read_to_string(&git).ok()?;
        let gitdir = PathBuf::from(t.trim().strip_prefix("gitdir:")?.trim());
        let gitdir = if gitdir.is_absolute() { gitdir } else { raiz.join(gitdir) };
        match std::fs::read_to_string(gitdir.join("commondir")) {
            Ok(c) => {
                let c = PathBuf::from(c.trim());
                if c.is_absolute() { c } else { gitdir.join(c) }
            }
            Err(_) => gitdir,
        }
    };
    std::fs::read_to_string(dir.join("info").join("exclude")).ok()
}

/// Archivo del repositorio: ruta relativa con `/` y ruta completa.
#[derive(Debug, Clone)]
pub struct Entrada {
    pub rel: String,
    pub ruta: PathBuf,
}

/// Recorre `raiz` una vez y devuelve los archivos no ignorados, ordenados.
#[cfg(test)]
pub fn recorrer(raiz: &Path) -> Vec<Entrada> {
    recorrer_todo(raiz).0
}

/// Como [`recorrer`], y ademas lo que no se miro (sin `.git`): enlaces simbolicos, carpetas de compilacion y lo que
/// ignora `.gitignore`, para que nada se salte en silencio.
pub fn recorrer_todo(raiz: &Path) -> (Vec<Entrada>, Vec<String>) {
    let mut omitidos = Vec::new();
    let mut ign = Ignorados::default();
    if let Some(t) = exclude_del_repositorio(raiz) {
        ign.anadir(&t, "");
    }
    let mut out = Vec::new();
    let mut pendientes = vec![(raiz.to_path_buf(), String::new())];
    while let Some((dir, rel)) = pendientes.pop() {
        if let Ok(t) = std::fs::read_to_string(dir.join(".gitignore")) {
            ign.anadir(&t, &rel);
        }
        let Ok(rd) = std::fs::read_dir(&dir) else { continue };
        for e in rd.flatten() {
            let nombre = e.file_name().to_string_lossy().to_string();
            let Ok(tipo) = e.file_type() else { continue };
            if nombre == ".git" {
                continue;
            }
            let r = format!("{rel}{nombre}");
            if tipo.is_symlink() {
                omitidos.push(r);
                continue;
            }
            if tipo.is_dir() {
                if nombre == "target" || nombre.starts_with("target-") || ign.ignorado(&r, true) {
                    omitidos.push(r);
                    continue;
                }
                pendientes.push((e.path(), format!("{r}/")));
            } else if !ign.ignorado(&r, false) {
                out.push(Entrada { rel: r, ruta: e.path() });
            } else {
                omitidos.push(r);
            }
        }
    }
    out.sort_by(|a, b| a.rel.cmp(&b.rel));
    omitidos.sort();
    (out, omitidos)
}

/// Reparte `trabajo` entre hilos y junta los resultados en orden.
pub fn en_paralelo<T: Sync, R: Send>(trabajo: &[T], f: impl Fn(&T) -> R + Sync) -> Vec<R> {
    let hilos = std::thread::available_parallelism().map_or(4, |n| n.get()).clamp(1, 32);
    let trozo = trabajo.len().div_ceil(hilos).max(1);
    let f = &f;
    std::thread::scope(|s| {
        let manejadores: Vec<_> = trabajo.chunks(trozo).map(|c| s.spawn(move || c.iter().map(f).collect::<Vec<R>>())).collect();
        manejadores.into_iter().flat_map(|h| h.join().unwrap_or_default()).collect()
    })
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn comodines() {
        assert!(glob("*.pdb", "a.pdb"));
        assert!(!glob("*.pdb", "a/b.pdb"));
        assert!(glob("crates/*/tests/data/**", "crates/x/tests/data/a/b.bin"));
        assert!(glob("**/x", "a/b/x"));
        assert!(glob("**/x", "x"));
        assert!(glob(".env*", ".env.local"));
        assert!(glob("a?c", "abc"));
        assert!(!glob("a?c", "a/c"));
    }

    #[test]
    fn reglas_de_gitignore() {
        let mut i = Ignorados::default();
        i.anadir("target/\n*.log\n/perfil/\n.privado/\n!importante.log\n# comentario\n", "");
        i.anadir("salida.txt\n", "crates/x/");
        assert!(i.ignorado("target", true));
        assert!(!i.ignorado("target", false));
        assert!(i.ignorado("a/b/c.log", false));
        assert!(!i.ignorado("a/importante.log", false));
        assert!(i.ignorado("perfil", true));
        assert!(!i.ignorado("crates/perfil", true));
        assert!(i.ignorado("crates/x/salida.txt", false));
        assert!(!i.ignorado("crates/y/salida.txt", false));
        assert!(i.ignorado(".privado", true));
    }

    #[test]
    fn paralelo_conserva_el_orden() {
        let v: Vec<u32> = (0..1000).collect();
        let r = en_paralelo(&v, |x| x * 2);
        assert_eq!(r, v.iter().map(|x| x * 2).collect::<Vec<_>>());
        assert!(en_paralelo(&[] as &[u32], |x| *x).is_empty());
    }
}
