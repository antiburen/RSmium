//! `cargo x probar <nivel>`: humo, afectado, completo, estres y nocturno.

use crate::ejecucion::{self, Opciones, Veredicto};
use crate::grafo::Grafo;
use crate::{diff, minimos, proceso, suites};
use std::collections::BTreeSet;
use std::path::Path;

pub const HUMO: &str = "pruebas/humo.txt";

/// Que hay que probar por un cambio en `ruta` (relativa a la raiz).
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Alcance {
    /// Nada que compilar ni probar (documentacion, CI, minimos).
    Nada,
    /// Un crate del workspace (y los que dependen de el).
    Crate(String),
    /// Todo el workspace (manifiesto de la raiz, configuracion de cargo, archivos desconocidos).
    Todo,
}

pub fn alcance(g: &Grafo, ruta: &str) -> Alcance {
    let ruta = ruta.trim().trim_start_matches("./").replace('\\', "/");
    if ruta.is_empty() {
        return Alcance::Nada;
    }
    let nombre = ruta.rsplit('/').next().unwrap_or(&ruta);
    if let Some(c) = g.crate_de(&ruta) {
        // La ficha del crate no se compila.
        if nombre.ends_with(".md") {
            return Alcance::Nada;
        }
        return Alcance::Crate(c.nombre.clone());
    }
    let documental = nombre.ends_with(".md") || ruta.starts_with("docs/") || ruta.starts_with(".github/") || ruta.starts_with("pruebas/");
    let sin_efecto = matches!(nombre, "LICENSE" | ".gitignore" | ".gitattributes");
    if documental || sin_efecto {
        return Alcance::Nada;
    }
    // Cargo.toml o Cargo.lock de la raiz, .cargo/, clippy.toml, rustfmt.toml, rust-toolchain y lo desconocido.
    Alcance::Todo
}

/// Crates a probar por una lista de rutas cambiadas: los tocados y todos sus dependientes.
/// `None` significa todo el workspace.
pub fn afectados(g: &Grafo, rutas: &[String]) -> (Option<BTreeSet<String>>, Vec<String>) {
    let mut tocados = BTreeSet::new();
    let mut motivos = Vec::new();
    for r in rutas {
        match alcance(g, r) {
            Alcance::Nada => {}
            Alcance::Crate(c) => {
                tocados.insert(c);
            }
            Alcance::Todo => {
                motivos.push(format!("{r} afecta a todo el workspace"));
                return (None, motivos);
            }
        }
    }
    let todos = g.dependientes(&tocados);
    for c in &todos {
        let por = if tocados.contains(c) { "tocado".to_string() } else { "depende de un crate tocado".to_string() };
        motivos.push(format!("{c}: {por}"));
    }
    (Some(todos), motivos)
}

/// Entrada de `afectado`: rutas en argumentos, o por la entrada estandar una lista o un diff.
pub fn rutas_de_entrada(args: &[String], entrada: impl FnOnce() -> String) -> Vec<String> {
    let es_diff = args.iter().any(|a| a == "--diff");
    let libres: Vec<String> = args.iter().filter(|a| !a.starts_with("--")).cloned().collect();
    if !libres.is_empty() && !es_diff {
        return libres;
    }
    let texto = entrada();
    if es_diff || texto.lines().any(|l| l.starts_with("diff --git ") || l.starts_with("+++ ") || l.starts_with("@@ ")) {
        return diff::rutas(&diff::leer(&texto));
    }
    texto.lines().map(|l| l.trim().to_string()).filter(|l| !l.is_empty()).collect()
}

/// Lineas de `pruebas/humo.txt`: argumentos para `cargo test`.
pub fn leer_humo(texto: &str) -> Vec<Vec<String>> {
    texto
        .lines()
        .map(|l| l.split('#').next().unwrap_or("").trim())
        .filter(|l| !l.is_empty())
        .map(|l| l.split_whitespace().map(str::to_string).collect())
        .collect()
}

/// Prueba los paquetes dados (`None`: todo el workspace). Con `--procesos N`, los paquetes cuyas pruebas
/// lanzan procesos van aparte, con `N` hilos y tras tomar una ranura de la maquina.
fn probar_paquetes(raiz: &Path, nombre: &str, paquetes: Option<&BTreeSet<String>>, tocados: &BTreeSet<String>, op: &Opciones) -> Veredicto {
    let p = |v: &BTreeSet<String>| v.iter().flat_map(|n| ["-p".to_string(), n.clone()]).collect::<Vec<_>>();
    if !op.cargo {
        let sel = match paquetes {
            None => vec!["--workspace".to_string()],
            Some(v) => p(v),
        };
        return crate::corredor::probar(raiz, nombre, &sel, tocados, op, op.paralelo);
    }
    let Some(hilos) = op.procesos else {
        let args = match paquetes {
            None => vec!["--workspace".to_string()],
            Some(v) => p(v),
        };
        return ejecucion::probar(raiz, nombre, &args, None, false, op);
    };
    let g = match Grafo::leer(raiz) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("{e}");
            return Veredicto::Falla;
        }
    };
    let todos: BTreeSet<String> = paquetes.cloned().unwrap_or_else(|| g.crates.keys().cloned().collect());
    let con: BTreeSet<String> = ejecucion::paquetes_con_procesos(raiz, &g).intersection(&todos).cloned().collect();
    let resto: BTreeSet<String> = todos.difference(&con).cloned().collect();
    let mut v = Veredicto::Bien;
    if !resto.is_empty() {
        let args = match paquetes {
            None => ["--workspace".to_string()].into_iter().chain(con.iter().flat_map(|n| ["--exclude".to_string(), n.clone()])).collect(),
            Some(_) => p(&resto),
        };
        v = v.max(ejecucion::probar(raiz, nombre, &args, None, false, op));
    }
    if !con.is_empty() {
        let n = format!("{nombre}: paquetes que lanzan procesos ({}), {hilos} hilo(s)", con.iter().cloned().collect::<Vec<_>>().join(", "));
        v = v.max(ejecucion::probar(raiz, &n, &p(&con), Some(hilos), true, op));
    }
    v
}

pub fn humo(raiz: &Path, op: &Opciones) -> Veredicto {
    let t = std::time::Instant::now();
    let texto = match std::fs::read_to_string(raiz.join(HUMO)) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{HUMO}: {e}");
            return Veredicto::Falla;
        }
    };
    let mut c = ejecucion::cargo_test(raiz);
    c.args(["--workspace", "--no-run"]);
    if !proceso::ejecutar("compilar el workspace con sus pruebas", &mut c).0 {
        return Veredicto::Falla;
    }
    let con_procesos = match (op.procesos, Grafo::leer(raiz)) {
        (Some(_), Ok(g)) => ejecucion::paquetes_con_procesos(raiz, &g),
        _ => BTreeSet::new(),
    };
    let mut v = Veredicto::Bien;
    for args in leer_humo(&texto) {
        let paquete = args.iter().position(|a| a == "-p").and_then(|i| args.get(i + 1));
        let limitar = paquete.is_some_and(|p| con_procesos.contains(p));
        let hilos = if limitar { op.procesos } else { None };
        v = v.max(ejecucion::probar(raiz, &format!("cargo test {}", args.join(" ")), &args, hilos, limitar, op));
    }
    eprintln!("humo: {} en {:.1} s", ejecucion::texto(v), t.elapsed().as_secs_f64());
    v
}

pub fn afectado(raiz: &Path, args: &[String], op: &Opciones) -> Veredicto {
    let g = match Grafo::leer(raiz) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("{e}");
            return Veredicto::Falla;
        }
    };
    // Los valores de las opciones no son rutas.
    let mut libres = Vec::new();
    let mut i = 0;
    while i < args.len() {
        if matches!(args[i].as_str(), "--repetir" | "--procesos" | "--ranuras" | "--paralelo") {
            i += 2;
            continue;
        }
        libres.push(args[i].clone());
        i += 1;
    }
    let rutas = rutas_de_entrada(&libres, || std::io::read_to_string(std::io::stdin()).unwrap_or_default());
    let (crates, motivos) = afectados(&g, &rutas);
    for m in &motivos {
        eprintln!("  {m}");
    }
    let mostrar = args.iter().any(|a| a == "--mostrar");
    match crates {
        None if mostrar => {
            println!("--workspace");
            Veredicto::Bien
        }
        None => completo(raiz, op),
        Some(c) if c.is_empty() => {
            if !mostrar {
                eprintln!("afectado: ningun crate tocado; nada que probar");
            }
            Veredicto::Bien
        }
        Some(c) if mostrar => {
            println!("{}", c.iter().cloned().collect::<Vec<_>>().join(" "));
            Veredicto::Bien
        }
        Some(c) => {
            let tocados: BTreeSet<String> = rutas
                .iter()
                .filter_map(|r| match alcance(&g, r) {
                    Alcance::Crate(n) => Some(n),
                    _ => None,
                })
                .collect();
            probar_paquetes(raiz, &format!("pruebas de {} crate(s) afectados", c.len()), Some(&c), &tocados, op)
        }
    }
}

pub fn completo(raiz: &Path, op: &Opciones) -> Veredicto {
    probar_paquetes(raiz, "pruebas de todo el workspace", None, &BTreeSet::new(), op)
}

/// Ejecuta las suites externas disponibles y compara con los minimos.
pub fn suites(raiz: &Path, solo: Option<&str>, salida: Option<&str>, exigir: bool) -> bool {
    let texto = std::fs::read_to_string(raiz.join(minimos::ARCHIVO)).unwrap_or_default();
    let tabla = match minimos::leer(&texto) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{}: {e}", minimos::ARCHIVO);
            return false;
        }
    };
    let e = suites::ejecutar(raiz, &tabla, solo);
    if let Some(p) = salida
        && let Err(err) = std::fs::write(p, minimos::escribir(&e.resultados))
    {
        eprintln!("{p}: {err}");
    }
    print!("{}", minimos::escribir(&e.resultados));
    let mut considerados = tabla.clone();
    considerados.retain(|k, _| !e.omitidas.contains(k) && solo.is_none_or(|s| k.0 == s));
    let c = minimos::comparar(&considerados, &e.resultados);
    eprint!("{}", c.informe());
    for (s, k) in &e.omitidas {
        eprintln!("OMITIDA   {s} {k} (suite o carpeta no disponible)");
    }
    let ok = !c.falla() && e.errores.is_empty() && (!exigir || e.omitidas.is_empty());
    eprintln!("suites: {}", if ok { "ningun minimo baja" } else { "FALLO" });
    ok
}

/// Lo que se ejecuta con el recolector en cada punto seguro: que y los argumentos de `cargo test`.
const EN_ESTRES: [(&str, &[&str]); 4] = [
    ("rsm-js", &["-p", "rsm-js"]),
    ("la recoleccion de rsm-webapi", &["-p", "rsm-webapi", "--test", "gc"]),
    ("las clases al azar de rsm-webapi", &["-p", "rsm-webapi", "--test", "dom", CLASES_AL_AZAR]),
    // Marca con el mismo recolector (ver `rsm_js::Embedder`).
    ("WebAssembly", &["-p", "rsm-webapi", "--test", "wasm", "--test", "wasm_gc"]),
];
const CLASES_AL_AZAR: &str = "consultas_por_clase_tras_cambios_al_azar";

/// El recolector en cada punto seguro (`RSM_JS_ESTRES`): un objeto que no se marca o una barrera que
/// falta fallan siempre, no solo cuando una recoleccion cae justo ahi. Es lento, por eso es parte
/// aparte (un trabajo paralelo del nocturno) y no va en `completo`.
pub fn estres(raiz: &Path, op: &Opciones) -> Veredicto {
    let op = Opciones { entorno: vec![("RSM_JS_ESTRES", "1")], ..op.clone() };
    EN_ESTRES.iter().fold(Veredicto::Bien, |peor, (que, args)| {
        let args: Vec<String> = args.iter().map(|a| a.to_string()).collect();
        peor.max(ejecucion::probar(raiz, &format!("{que} con el recolector en cada punto seguro"), &args, None, false, &op))
    })
}

pub fn nocturno(raiz: &Path, exigir: bool, con_presupuestos: bool, con_estres: bool, op: &Opciones) -> Veredicto {
    let a = completo(raiz, op);
    let b = if suites(raiz, None, None, exigir) { Veredicto::Bien } else { Veredicto::Falla };
    let c = if !con_presupuestos || crate::presupuestos::ejecutar(raiz, None, None) { Veredicto::Bien } else { Veredicto::Falla };
    let d = if con_estres { estres(raiz, op) } else { Veredicto::Bien };
    a.max(b).max(c).max(d)
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn grafo() -> Grafo {
        let mut g = Grafo::default();
        let c = |n: &str, d: &str, deps: &[&str]| crate::grafo::Crate {
            nombre: n.into(),
            dir: d.into(),
            deps: deps.iter().map(|s| s.to_string()).collect(),
            normales: Default::default(),
            lib: true,
        };
        for x in [c("rsm-a", "crates/a", &[]), c("rsm-b", "crates/b", &["rsm-a"]), c("rsm-c", "crates/c", &["rsm-b"]), c("rsm-d", "crates/d", &[])] {
            g.crates.insert(x.nombre.clone(), x);
        }
        g
    }

    fn lista(v: Option<BTreeSet<String>>) -> Option<Vec<String>> {
        v.map(|s| s.into_iter().collect())
    }

    #[test]
    fn alcance_de_cada_ruta() {
        let g = grafo();
        assert_eq!(alcance(&g, "crates/b/src/lib.rs"), Alcance::Crate("rsm-b".into()));
        assert_eq!(alcance(&g, "crates/b/tests/data/x.bin"), Alcance::Crate("rsm-b".into()));
        assert_eq!(alcance(&g, "crates/b/README.md"), Alcance::Nada);
        assert_eq!(alcance(&g, "docs/estado/js.md"), Alcance::Nada);
        assert_eq!(alcance(&g, ".github/workflows/ci.yml"), Alcance::Nada);
        assert_eq!(alcance(&g, "pruebas/minimos.txt"), Alcance::Nada);
        assert_eq!(alcance(&g, "Cargo.toml"), Alcance::Todo);
        assert_eq!(alcance(&g, "Cargo.lock"), Alcance::Todo);
        assert_eq!(alcance(&g, ".cargo/config.toml"), Alcance::Todo);
        assert_eq!(alcance(&g, "algo-nuevo.txt"), Alcance::Todo);
    }

    #[test]
    fn dependientes_transitivos() {
        let g = grafo();
        let (c, _) = afectados(&g, &["crates/a/src/x.rs".into()]);
        assert_eq!(lista(c), Some(vec!["rsm-a".into(), "rsm-b".into(), "rsm-c".into()]));
        let (c, _) = afectados(&g, &["crates/c/src/x.rs".into(), "crates/d/tests/t.rs".into()]);
        assert_eq!(lista(c), Some(vec!["rsm-c".into(), "rsm-d".into()]));
        let (c, _) = afectados(&g, &["docs/ARCHITECTURE.md".into()]);
        assert_eq!(lista(c), Some(vec![]));
        let (c, m) = afectados(&g, &["crates/a/src/x.rs".into(), "Cargo.toml".into()]);
        assert_eq!(c, None);
        assert!(m[0].contains("Cargo.toml"));
    }

    #[test]
    fn entrada_por_argumentos_lista_o_diff() {
        let args = vec!["crates/a/src/x.rs".to_string()];
        assert_eq!(rutas_de_entrada(&args, || unreachable!()), ["crates/a/src/x.rs"]);
        assert_eq!(rutas_de_entrada(&[], || "crates/a/x.rs\n\n crates/b/y.rs \n".into()), ["crates/a/x.rs", "crates/b/y.rs"]);
        let d = "diff --git a/crates/a/x.rs b/crates/a/x.rs\n--- a/crates/a/x.rs\n+++ b/crates/a/x.rs\n@@ -1 +1 @@\n-a\n+b\n";
        assert_eq!(rutas_de_entrada(&[], || d.into()), ["crates/a/x.rs"]);
        assert_eq!(rutas_de_entrada(&["--diff".into()], || d.into()), ["crates/a/x.rs"]);
    }

    #[test]
    fn grafo_real_del_workspace() {
        // El workspace de verdad: rsm-dom lo usan, entre otros, html, css y el navegador.
        let g = Grafo::leer(&proceso::raiz()).unwrap();
        let (c, _) = afectados(&g, &["crates/dom/src/lib.rs".into()]);
        let c = c.unwrap();
        for n in ["rsm-dom", "rsm-html", "rsm-css", "rsm-layout", "rsm-webapi", "rsm-engine", "rsmium"] {
            assert!(c.contains(n), "falta {n} en {c:?}");
        }
        assert!(!c.contains("rsm-js") && !c.contains("rsm-sys"));
        let (c, _) = afectados(&g, &["crates/browser/src/main.rs".into()]);
        assert_eq!(lista(c), Some(vec!["rsmium".into()]));
    }

    #[test]
    fn el_nocturno_pasa_el_estres_del_recolector() {
        // En CI va en un trabajo propio: el principal lo salta, y el otro tiene que estar.
        let t = std::fs::read_to_string(proceso::raiz().join(".github/workflows/nocturno.yml")).unwrap();
        assert!(t.contains("cargo x probar nocturno --exigir --sin-estres"));
        assert!(t.contains("run: cargo x probar estres"));
    }

    #[test]
    fn las_pruebas_del_estres_existen() {
        // Un filtro que no casa con ninguna prueba pasa sin ejecutar nada.
        let t = std::fs::read_to_string(proceso::raiz().join("crates/webapi/tests/dom.rs")).unwrap();
        assert!(t.contains(&format!("fn {CLASES_AL_AZAR}()")));
        for f in ["gc", "wasm", "wasm_gc"] {
            assert!(proceso::raiz().join(format!("crates/webapi/tests/{f}.rs")).is_file());
        }
    }

    #[test]
    fn formato_de_humo() {
        let h = leer_humo("# comentario\n-p rsm-protocol --lib\n\n-p rsmium --test processes  # proceso real\n");
        assert_eq!(h, [vec!["-p", "rsm-protocol", "--lib"], vec!["-p", "rsmium", "--test", "processes"]]);
    }

    #[test]
    fn humo_del_repositorio_es_valido() {
        // Cada linea nombra un paquete del workspace y un objetivo que existe.
        let raiz = proceso::raiz();
        let g = Grafo::leer(&raiz).unwrap();
        let texto = std::fs::read_to_string(raiz.join(HUMO)).unwrap();
        let lineas = leer_humo(&texto);
        assert!(!lineas.is_empty());
        for l in lineas {
            let p = l.iter().position(|a| a == "-p").and_then(|i| l.get(i + 1)).expect("cada linea lleva -p");
            let c = g.crates.get(p).unwrap_or_else(|| panic!("{p} no es del workspace"));
            if let Some(t) = l.iter().position(|a| a == "--test").and_then(|i| l.get(i + 1)) {
                assert!(raiz.join(&c.dir).join("tests").join(format!("{t}.rs")).is_file(), "{p}: no existe la prueba {t}");
            }
        }
    }
}
