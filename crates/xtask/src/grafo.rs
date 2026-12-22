//! Grafo de crates del workspace, leido de los `Cargo.toml` (sin `cargo metadata` ni listas a mano).

use crate::toml::{self, Valor};
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::Path;

#[derive(Debug, Clone)]
pub struct Crate {
    pub nombre: String,
    /// Carpeta relativa a la raiz, con `/` y sin barra final (`crates/js`).
    pub dir: String,
    /// Paquetes del workspace de los que depende (normales, de desarrollo y de compilacion).
    pub deps: BTreeSet<String>,
    /// Solo las de `dependencies` y `build-dependencies` (sin las de pruebas).
    pub normales: BTreeSet<String>,
    /// Si tiene objetivo de biblioteca (`src/lib.rs` o `[lib] path`): solo entonces hay pruebas de documentacion.
    pub lib: bool,
}

#[derive(Debug, Clone, Default)]
pub struct Grafo {
    pub crates: BTreeMap<String, Crate>,
}

/// Tablas de dependencias de un manifiesto: `dependencies`, `dev-dependencies`,
/// `build-dependencies` y sus variantes por plataforma (`target.X.dependencies`).
pub fn es_tabla_de_deps(tabla: &[String]) -> bool {
    let ultima = |t: &[String]| {
        t.last().is_some_and(|x| matches!(x.as_str(), "dependencies" | "dev-dependencies" | "build-dependencies" | "dev_dependencies" | "build_dependencies"))
    };
    match tabla {
        [_] => ultima(tabla),
        [w, d] if w == "workspace" && d == "dependencies" => true,
        [t, _, _] if t == "target" => ultima(tabla),
        _ => false,
    }
}

/// Una dependencia declarada: nombre con el que se declara, campos y linea.
#[derive(Debug, Clone)]
pub struct Dep {
    pub alias: String,
    pub campos: Vec<(String, Valor)>,
    pub linea: usize,
    /// Tabla de dependencias en la que se declara (`dependencies`, `target.X.dev-dependencies`...).
    pub tabla: Vec<String>,
}

impl Dep {
    pub fn campo(&self, k: &str) -> Option<&Valor> {
        self.campos.iter().find(|(c, _)| c == k).map(|(_, v)| v)
    }
}

/// Junta las entradas de dependencias de un manifiesto, en sus tres formas:
/// `x = "1"`, `x = { path = ".." }`, `x.workspace = true` y `[dependencies.x]`.
pub fn dependencias(entradas: &[toml::Entrada]) -> Vec<Dep> {
    let mut out: Vec<Dep> = Vec::new();
    for e in entradas {
        let (alias, campos): (String, Vec<(String, Valor)>) = if es_tabla_de_deps(&e.tabla) {
            match e.clave.as_slice() {
                [a] => match &e.valor {
                    Valor::Tabla(t) => (a.clone(), t.iter().map(|(k, v)| (k.join("."), v.clone())).collect()),
                    v => (a.clone(), vec![("version".into(), v.clone())]),
                },
                [a, rest @ ..] => (a.clone(), vec![(rest.join("."), e.valor.clone())]),
                [] => continue,
            }
        } else if e.tabla.len() >= 2 && es_tabla_de_deps(&e.tabla[..e.tabla.len() - 1]) {
            (e.tabla[e.tabla.len() - 1].clone(), vec![(e.clave.join("."), e.valor.clone())])
        } else {
            continue;
        };
        let tabla = if es_tabla_de_deps(&e.tabla) { e.tabla.clone() } else { e.tabla[..e.tabla.len() - 1].to_vec() };
        // Los campos sueltos de una misma dependencia (`x.workspace = true`, `[dependencies.x]`) se juntan.
        match out.iter_mut().find(|d| d.alias == alias && d.tabla == tabla) {
            Some(d) => d.campos.extend(campos),
            None => out.push(Dep { alias, campos, linea: e.linea, tabla }),
        }
    }
    out
}
impl Grafo {
    /// Lee el workspace de `raiz`.
    pub fn leer(raiz: &Path) -> Result<Grafo, String> {
        let texto = std::fs::read_to_string(raiz.join("Cargo.toml")).map_err(|e| format!("Cargo.toml de la raiz: {e}"))?;
        let entradas = toml::leer(&texto);
        let lista = |clave: &str| -> Vec<String> {
            entradas
                .iter()
                .find(|e| e.tabla == ["workspace"] && e.clave == [clave])
                .map(|e| match &e.valor {
                    Valor::Arreglo(v) => v.iter().filter_map(|x| x.cadena().map(str::to_string)).collect(),
                    _ => Vec::new(),
                })
                .unwrap_or_default()
        };
        let excluidos = lista("exclude");
        let mut dirs: Vec<String> = Vec::new();
        for m in lista("members") {
            for d in expandir(raiz, &m) {
                if !excluidos.contains(&d) && raiz.join(&d).join("Cargo.toml").is_file() && !dirs.contains(&d) {
                    dirs.push(d);
                }
            }
        }
        // Alias del workspace (`[workspace.dependencies]`) a carpeta.
        let mut alias_ws: BTreeMap<String, String> = BTreeMap::new();
        for d in dependencias(&entradas) {
            if let Some(p) = d.campo("path").and_then(Valor::cadena) {
                alias_ws.insert(d.alias.clone(), normalizar(p));
            }
        }
        let mut por_dir: BTreeMap<String, String> = BTreeMap::new();
        let mut manifiestos = Vec::new();
        for d in &dirs {
            let t = std::fs::read_to_string(raiz.join(d).join("Cargo.toml")).map_err(|e| format!("{d}/Cargo.toml: {e}"))?;
            let e = toml::leer(&t);
            let nombre = e
                .iter()
                .find(|x| x.tabla == ["package"] && x.clave == ["name"])
                .and_then(|x| x.valor.cadena().map(str::to_string))
                .ok_or_else(|| format!("{d}/Cargo.toml sin [package] name"))?;
            por_dir.insert(d.clone(), nombre.clone());
            manifiestos.push((d.clone(), nombre, e));
        }
        let mut g = Grafo::default();
        for (dir, nombre, e) in manifiestos {
            let mut deps = BTreeSet::new();
            let mut normales = BTreeSet::new();
            for d in dependencias(&e) {
                let destino = if d.campo("workspace") == Some(&Valor::Bool(true)) {
                    alias_ws.get(&d.alias).cloned()
                } else {
                    d.campo("path").and_then(Valor::cadena).map(|p| normalizar(&format!("{dir}/{p}")))
                };
                if let Some(n) = destino.and_then(|p| por_dir.get(&p)) {
                    deps.insert(n.clone());
                    if d.tabla.last().is_none_or(|t| t != "dev-dependencies" && t != "dev_dependencies") {
                        normales.insert(n.clone());
                    }
                }
            }
            let lib = raiz.join(&dir).join("src/lib.rs").is_file() || e.iter().any(|x| x.tabla == ["lib"] && x.clave == ["path"]);
            g.crates.insert(nombre.clone(), Crate { nombre, dir, deps, normales, lib });
        }
        Ok(g)
    }

    /// El crate que contiene una ruta (relativa a la raiz), por el prefijo mas largo.
    pub fn crate_de(&self, ruta: &str) -> Option<&Crate> {
        self.crates.values().filter(|c| ruta.starts_with(&c.dir) && ruta.as_bytes().get(c.dir.len()) == Some(&b'/')).max_by_key(|c| c.dir.len())
    }

    /// Los crates dados y todos los que dependen de ellos, directa o indirectamente.
    pub fn dependientes(&self, de: &BTreeSet<String>) -> BTreeSet<String> {
        let mut inversa: BTreeMap<&str, Vec<&str>> = BTreeMap::new();
        for c in self.crates.values() {
            for d in &c.deps {
                inversa.entry(d.as_str()).or_default().push(c.nombre.as_str());
            }
        }
        let mut vistos: BTreeSet<String> = BTreeSet::new();
        let mut cola: VecDeque<&str> = de.iter().map(|s| s.as_str()).collect();
        while let Some(n) = cola.pop_front() {
            if !vistos.insert(n.to_string()) {
                continue;
            }
            for &m in inversa.get(n).map(|v| v.as_slice()).unwrap_or(&[]) {
                cola.push_back(m);
            }
        }
        vistos
    }
}

/// Expande un miembro con comodines de una sola carpeta (`crates/*`).
fn expandir(raiz: &Path, patron: &str) -> Vec<String> {
    let partes: Vec<&str> = patron.trim_end_matches('/').split('/').collect();
    let mut actuales = vec![String::new()];
    for p in partes {
        let mut sig = Vec::new();
        for a in &actuales {
            if p.contains('*') || p.contains('?') {
                let Ok(rd) = std::fs::read_dir(raiz.join(a)) else { continue };
                let mut nombres: Vec<String> =
                    rd.flatten().filter(|e| e.file_type().is_ok_and(|t| t.is_dir())).map(|e| e.file_name().to_string_lossy().to_string()).collect();
                nombres.sort();
                for n in nombres {
                    if crate::archivos::glob(p, &n) {
                        sig.push(format!("{a}{n}/"));
                    }
                }
            } else {
                sig.push(format!("{a}{p}/"));
            }
        }
        actuales = sig;
    }
    actuales.into_iter().map(|s| s.trim_end_matches('/').to_string()).collect()
}

/// Quita `./` y resuelve `..` en una ruta relativa con `/`.
fn normalizar(p: &str) -> String {
    let mut out: Vec<&str> = Vec::new();
    for s in p.split(['/', '\\']) {
        match s {
            "" | "." => {}
            ".." => {
                out.pop();
            }
            s => out.push(s),
        }
    }
    out.join("/")
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn escribir(raiz: &Path, ruta: &str, texto: &str) {
        let p = raiz.join(ruta);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, texto).unwrap();
    }

    pub fn workspace_de_prueba(nombre: &str) -> std::path::PathBuf {
        let raiz = std::env::temp_dir().join(format!("rsm-xtask-{nombre}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&raiz);
        escribir(
            &raiz,
            "Cargo.toml",
            "[workspace]\nmembers = [\"crates/*\", \"herramienta\"]\nexclude = [\"crates/fuera\"]\n[workspace.dependencies]\nrsm-a = { path = \"crates/a\" }\nrsm-b = { path = \"crates/b\" }\n",
        );
        escribir(&raiz, "crates/a/Cargo.toml", "[package]\nname = \"rsm-a\"\n[dependencies]\n");
        escribir(&raiz, "crates/b/Cargo.toml", "[package]\nname = \"rsm-b\"\n[dependencies]\nrsm-a.workspace = true\n");
        escribir(&raiz, "crates/c/Cargo.toml", "[package]\nname = \"rsm-c\"\n[dev-dependencies]\nrsm-b = { workspace = true }\n");
        escribir(&raiz, "crates/d/Cargo.toml", "[package]\nname = \"rsm-d\"\n[dependencies.rsm-a]\npath = \"../a\"\n");
        escribir(&raiz, "crates/fuera/Cargo.toml", "[package]\nname = \"fuera\"\n");
        escribir(&raiz, "herramienta/Cargo.toml", "[package]\nname = \"herr\"\n[target.'cfg(windows)'.dependencies]\nrsm-c = { path = \"../crates/c\" }\n");
        raiz
    }

    #[test]
    fn lee_miembros_y_dependencias() {
        let raiz = workspace_de_prueba("grafo");
        let g = Grafo::leer(&raiz).unwrap();
        assert_eq!(g.crates.keys().cloned().collect::<Vec<_>>(), ["herr", "rsm-a", "rsm-b", "rsm-c", "rsm-d"]);
        assert_eq!(g.crates["rsm-b"].deps.iter().cloned().collect::<Vec<_>>(), ["rsm-a"]);
        assert_eq!(g.crates["rsm-c"].deps.iter().cloned().collect::<Vec<_>>(), ["rsm-b"]);
        assert!(g.crates["rsm-c"].normales.is_empty(), "rsm-b solo es de pruebas");
        assert_eq!(g.crates["rsm-b"].normales.iter().cloned().collect::<Vec<_>>(), ["rsm-a"]);
        assert_eq!(g.crates["rsm-d"].deps.iter().cloned().collect::<Vec<_>>(), ["rsm-a"]);
        assert_eq!(g.crates["herr"].deps.iter().cloned().collect::<Vec<_>>(), ["rsm-c"]);
        assert_eq!(g.crate_de("crates/b/src/lib.rs").map(|c| c.nombre.as_str()), Some("rsm-b"));
        assert!(!g.crates["rsm-b"].lib, "sin src/lib.rs ni [lib] no hay biblioteca");
        assert_eq!(g.crate_de("crates/bb/src/lib.rs").map(|c| c.nombre.as_str()), None);
        let todos = g.dependientes(&BTreeSet::from(["rsm-a".to_string()]));
        assert_eq!(todos.into_iter().collect::<Vec<_>>(), ["herr", "rsm-a", "rsm-b", "rsm-c", "rsm-d"]);
        let solo = g.dependientes(&BTreeSet::from(["rsm-c".to_string()]));
        assert_eq!(solo.into_iter().collect::<Vec<_>>(), ["herr", "rsm-c"]);
        let _ = std::fs::remove_dir_all(&raiz);
    }

    #[test]
    fn rutas_normalizadas() {
        assert_eq!(normalizar("crates/x/../y/./z"), "crates/y/z");
        assert_eq!(normalizar("./a\\b"), "a/b");
    }
}
