//! Ejecucion de pruebas con deteccion de inestables y limite de pruebas que lanzan procesos.
//!
//! Una prueba que falla se vuelve a ejecutar sola. Si entonces pasa, o si falla solo en algunas de las
//! repeticiones, es **inestable**: depende de la carga de la maquina, del orden o del tiempo. Eso sigue
//! siendo un fallo que hay que arreglar (RULES, regla 9): el informe lo distingue y el codigo de salida
//! tambien, pero nunca se da por buena.

use crate::grafo::Grafo;
use crate::proceso;
use std::collections::{BTreeMap, BTreeSet};
use std::fs::File;
use std::io::{BufRead, BufReader};
use std::path::Path;
use std::process::{Command, Stdio};
use std::time::{Duration, Instant};

/// Veces que se repite a solas cada prueba que fallo.
pub const REPETICIONES_AISLADAS: u32 = 2;

/// Resultado de un nivel de pruebas, de mejor a peor.
#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Veredicto {
    Bien,
    /// Fallos que no se reproducen siempre. Sigue siendo un fallo.
    Inestable,
    /// Algun fallo se reproduce siempre (o no se pudo ejecutar).
    Falla,
}

#[derive(Debug, Clone, Default)]
pub struct Opciones {
    /// Veces que se ejecuta cada orden de pruebas.
    pub repetir: u32,
    /// Hilos para los paquetes cuyas pruebas lanzan procesos (`None`: sin limite).
    pub procesos: Option<usize>,
    /// Ranuras de la maquina para esos paquetes, compartidas entre todas las copias del proyecto.
    pub ranuras: usize,
    /// Binarios de pruebas a la vez en el corredor propio (`--paralelo N`, `RSM_PRUEBAS_PARALELO`).
    pub paralelo: usize,
    /// Usar `cargo test` en vez del corredor propio (`--cargo`).
    pub cargo: bool,
    /// Variables de entorno de las ordenes de [`probar`] (tambien al repetir a solas lo que falle).
    pub entorno: Vec<(&'static str, &'static str)>,
}

impl Opciones {
    /// Lee `--repetir N` y `--procesos N` de los argumentos; si faltan, `RSM_PRUEBAS_REPETIR`,
    /// `RSM_PRUEBAS_PROCESOS` y `RSM_PRUEBAS_RANURAS` del entorno.
    pub fn de_argumentos(args: &[String]) -> Result<Opciones, String> {
        let valor = |f: &str, var: &str| -> Result<Option<usize>, String> {
            let v = match args.iter().position(|a| a == f) {
                Some(i) => Some(args.get(i + 1).cloned().ok_or(format!("{f} necesita un numero"))?),
                None => std::env::var(var).ok(),
            };
            match v {
                Some(t) => t.trim().parse::<usize>().map(Some).map_err(|_| format!("{f}: `{t}` no es un numero")),
                None => Ok(None),
            }
        };
        let repetir = valor("--repetir", "RSM_PRUEBAS_REPETIR")?.unwrap_or(1).max(1) as u32;
        let procesos = valor("--procesos", "RSM_PRUEBAS_PROCESOS")?.map(|n| n.max(1));
        let ranuras = valor("--ranuras", "RSM_PRUEBAS_RANURAS")?.unwrap_or(1).max(1);
        let paralelo = valor("--paralelo", "RSM_PRUEBAS_PARALELO")?.unwrap_or_else(crate::corredor::trabajadores_por_omision).max(1);
        let cargo = args.iter().any(|a| a == "--cargo");
        Ok(Opciones { repetir, procesos, ranuras, paralelo, cargo, entorno: Vec::new() })
    }
}

/// Un fallo: que objetivo de `cargo test` y, si se sabe, que prueba.
#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Fallo {
    pub paquete: Option<String>,
    /// Seleccion del objetivo: `--lib`, `--bins`, `--doc` o `--test nombre`.
    pub objetivo: Vec<String>,
    pub prueba: Option<String>,
}

impl Fallo {
    pub fn describir(&self) -> String {
        let p = self.paquete.as_deref().map(|p| format!("-p {p} ")).unwrap_or_default();
        match &self.prueba {
            Some(t) => format!("{p}{} {t}", self.objetivo.join(" ")),
            None => format!("{p}{} (el objetivo entero)", self.objetivo.join(" ")),
        }
    }

    /// Argumentos de `cargo test` para repetirlo a solas.
    pub fn argumentos(&self) -> Vec<String> {
        let mut v = Vec::new();
        match &self.paquete {
            Some(p) => v.extend(["-p".to_string(), p.clone()]),
            None => v.push("--workspace".into()),
        }
        v.extend(self.objetivo.iter().cloned());
        if let Some(t) = &self.prueba {
            v.extend(["--".to_string(), "--exact".to_string(), t.clone()]);
        }
        v
    }
}

/// Paquete de la ruta de un ejecutable de pruebas (`...\build\<paquete>/<hash>\...` o `deps\<nombre>-<hash>`).
fn paquete_de_ejecutable(ruta: &str) -> Option<String> {
    let r = ruta.replace('\\', "/");
    if let Some(i) = r.find("/build/") {
        let resto = &r[i + 7..];
        let p: String = resto.chars().take_while(|&c| c != '/').collect();
        if !p.is_empty() && resto.len() > p.len() {
            return Some(p);
        }
    }
    None
}

/// `-p paquete --test x` (lo que cargo sugiere para repetir un objetivo).
fn leer_sugerencia(s: &str) -> Option<(Option<String>, Vec<String>)> {
    let ini = s.find("`-p ")?;
    let fin = s[ini + 1..].find('`')? + ini + 1;
    let partes: Vec<&str> = s[ini + 1..fin].split_whitespace().collect();
    let paquete = partes.get(1).map(|s| s.to_string());
    let objetivo = partes.iter().skip(2).map(|s| s.to_string()).collect();
    Some((paquete, objetivo))
}

/// `--bin x` (lo que sugiere cargo) y `--bins` (lo que se deduce de `src/main.rs`) son el mismo objetivo.
fn mismo_objetivo(a: &[String], b: &[String]) -> bool {
    let bin = |v: &[String]| v.first().is_some_and(|x| x.starts_with("--bin"));
    a == b || (bin(a) && bin(b))
}

/// Lee de la salida de `cargo test` los fallos, con su objetivo. Con `-q` cargo no dice que ejecutable
/// corre: los nombres que fallan se asignan a la sugerencia `to rerun pass -p ...` que sigue a su ejecutable.
pub fn analizar_salida(salida: &str) -> Vec<Fallo> {
    let mut fallos: BTreeSet<Fallo> = BTreeSet::new();
    let mut actual: (Option<String>, Vec<String>) = (None, Vec::new());
    let mut con_nombre: BTreeSet<(Option<String>, Vec<String>)> = BTreeSet::new();
    let mut sugeridos: Vec<(Option<String>, Vec<String>)> = Vec::new();
    // Nombres vistos sin objetivo conocido, a la espera de la sugerencia de cargo.
    let mut sin_objetivo: BTreeSet<String> = BTreeSet::new();
    for l in salida.lines() {
        let t = l.trim();
        let nombre = t
            .strip_prefix("---- ")
            .and_then(|r| r.strip_suffix(" stdout ----"))
            .or_else(|| t.strip_prefix("test ").and_then(|r| r.strip_suffix(" ... FAILED")))
            .or_else(|| t.strip_suffix(" --- FAILED"));
        if let Some(r) = t.strip_prefix("Running ") {
            let (fuente, exe) = r.split_once(" (").unwrap_or((r, ""));
            let fuente = fuente.trim_start_matches("unittests ").replace('\\', "/");
            let objetivo = if fuente.ends_with("src/lib.rs") {
                vec!["--lib".to_string()]
            } else if fuente.starts_with("src/") {
                vec!["--bins".to_string()]
            } else if let Some(n) = fuente.strip_prefix("tests/").and_then(|n| n.strip_suffix(".rs")) {
                vec!["--test".to_string(), n.split('/').next().unwrap_or(n).to_string()]
            } else {
                Vec::new()
            };
            actual = (paquete_de_ejecutable(exe), objetivo);
        } else if let Some(c) = t.strip_prefix("Doc-tests ") {
            actual = (Some(c.trim().replace('_', "-")), vec!["--doc".to_string()]);
        } else if let Some(n) = nombre {
            let n = n.trim().to_string();
            if actual.1.is_empty() {
                sin_objetivo.insert(n);
            } else {
                fallos.insert(Fallo { paquete: actual.0.clone(), objetivo: actual.1.clone(), prueba: Some(n) });
                con_nombre.insert(actual.clone());
            }
        } else if t.contains("`-p ")
            && let Some(s) = leer_sugerencia(t)
        {
            if !sin_objetivo.is_empty() {
                for n in std::mem::take(&mut sin_objetivo) {
                    fallos.insert(Fallo { paquete: s.0.clone(), objetivo: s.1.clone(), prueba: Some(n) });
                }
                con_nombre.insert(s.clone());
            }
            sugeridos.push(s);
            actual = (None, Vec::new());
        }
    }
    // Nombres que no se pudieron atribuir: se repiten en todo el workspace.
    for n in sin_objetivo {
        fallos.insert(Fallo { paquete: None, objetivo: Vec::new(), prueba: Some(n) });
    }
    // Objetivos que fallaron sin nombrar ninguna prueba (un aborto, por ejemplo): se repiten enteros.
    for (p, o) in sugeridos {
        let nombrado = con_nombre.iter().any(|(cp, co)| mismo_objetivo(co, &o) && (cp.is_none() || *cp == p));
        if !nombrado && !o.is_empty() {
            fallos.insert(Fallo { paquete: p, objetivo: o, prueba: None });
        }
    }
    fallos.into_iter().collect()
}

/// Ejecuta una orden mostrando su salida y guardandola (salida y errores en un solo canal, en orden).
pub fn ejecutar_capturando(mut c: Command) -> (bool, String) {
    let Ok((lector, escritor)) = std::io::pipe() else { return (false, "no se pudo crear la tuberia".into()) };
    let Ok(copia) = escritor.try_clone() else { return (false, "no se pudo duplicar la tuberia".into()) };
    c.stdin(Stdio::null()).stdout(copia).stderr(escritor);
    let hijo = c.spawn();
    // La orden guarda los extremos de escritura: hay que soltarla para ver el final de la salida.
    drop(c);
    let mut hijo = match hijo {
        Ok(h) => h,
        Err(e) => return (false, format!("no se pudo ejecutar: {e}")),
    };
    let mut todo = String::new();
    for l in BufReader::new(lector).lines() {
        let Ok(l) = l else { break };
        eprintln!("{l}");
        todo.push_str(&l);
        todo.push('\n');
    }
    let ok = hijo.wait().is_ok_and(|s| s.success());
    (ok, todo)
}

/// Paquetes con pruebas de integracion que lanzan procesos (renderers, procesos de medios, ejecutables).
/// Se detectan leyendo `tests/`, sin listas a mano.
pub fn paquetes_con_procesos(raiz: &Path, g: &Grafo) -> BTreeSet<String> {
    // Sin `.spawn(`: es tambien la de los hilos, y un proceso siempre pasa por `Command::new`.
    const MARCAS: &[&str] = &["CARGO_BIN_EXE_", "sandbox::launch", "Command::new"];
    let mut out = BTreeSet::new();
    for c in g.crates.values() {
        let mut pendientes = vec![raiz.join(&c.dir).join("tests")];
        'paquete: while let Some(d) = pendientes.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    if e.file_name() != "data" {
                        pendientes.push(p);
                    }
                } else if p.extension().is_some_and(|x| x == "rs") && std::fs::read_to_string(&p).is_ok_and(|t| MARCAS.iter().any(|m| t.contains(m))) {
                    out.insert(c.nombre.clone());
                    break 'paquete;
                }
            }
        }
    }
    out
}

/// Ranura de la maquina para pruebas que lanzan procesos: un archivo bloqueado de una carpeta comun a
/// todas las copias del proyecto. El bloqueo se suelta al acabar o si el proceso muere.
pub struct Ranura {
    _archivo: File,
}

pub fn tomar_ranura(ranuras: usize) -> Option<Ranura> {
    tomar_ranura_en(&std::env::temp_dir().join("rsm-pruebas-procesos"), ranuras)
}

fn tomar_ranura_en(dir: &Path, ranuras: usize) -> Option<Ranura> {
    std::fs::create_dir_all(dir).ok()?;
    let t = Instant::now();
    let mut avisado = false;
    loop {
        for i in 0..ranuras {
            let Ok(f) = File::options().create(true).truncate(false).write(true).open(dir.join(format!("ranura-{i}.lock"))) else { continue };
            if f.try_lock().is_ok() {
                if avisado {
                    eprintln!("ranura {i} libre tras {:.0} s", t.elapsed().as_secs_f64());
                }
                return Some(Ranura { _archivo: f });
            }
        }
        if !avisado {
            eprintln!("esperando una ranura para pruebas con procesos (otra copia las esta ejecutando)...");
            avisado = true;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

/// Ejecuta `cargo test <args>` `op.repetir` veces, repite a solas lo que falle y clasifica el resultado.
/// `hilos`: limite de `--test-threads`; `ranura`: si hay que tomar una ranura de la maquina.
pub fn probar(raiz: &Path, nombre: &str, args: &[String], hilos: Option<usize>, ranura: bool, op: &Opciones) -> Veredicto {
    let _r = if ranura { tomar_ranura(op.ranuras) } else { None };
    let mut cuenta: BTreeMap<Fallo, u32> = BTreeMap::new();
    // Salida de las ejecuciones que fallaron, para guardarla con cada prueba que falle.
    let mut fallidas: Vec<(String, String)> = Vec::new();
    let mut sin_detalle = 0u32;
    let t = Instant::now();
    for i in 1..=op.repetir {
        let mut c = orden(raiz, op);
        c.args(["--no-fail-fast"]).args(args);
        if let Some(h) = hilos {
            if !args.iter().any(|a| a == "--") {
                c.arg("--");
            }
            c.arg(format!("--test-threads={h}"));
        }
        let etiqueta = if op.repetir > 1 { format!("{nombre} ({i} de {})", op.repetir) } else { nombre.to_string() };
        eprintln!("==> {etiqueta}");
        let (ok, salida) = ejecutar_capturando(c);
        crate::omitidas::anotar(&salida);
        let fallos = analizar_salida(&salida);
        if !ok {
            fallidas.push((format!("ejecucion {i} de {}", op.repetir), salida.clone()));
        }
        if !ok && fallos.is_empty() {
            sin_detalle += 1;
        }
        for f in fallos {
            *cuenta.entry(f).or_default() += 1;
        }
        eprintln!("<== {etiqueta}: {}", if ok { "bien" } else { "FALLO" });
    }
    let mut veredicto = if sin_detalle > 0 { Veredicto::Falla } else { Veredicto::Bien };
    if sin_detalle > 0 {
        eprintln!("{nombre}: fallo sin pruebas identificables (no compila o no se pudo ejecutar)");
    }
    let mut informe = Vec::new();
    for (f, veces) in &cuenta {
        let mut pasa = 0;
        let mut intentos = fallidas.clone();
        for i in 1..=REPETICIONES_AISLADAS {
            let mut c = orden(raiz, op);
            c.args(f.argumentos());
            eprintln!("==> a solas: {}", f.describir());
            let (ok, salida) = ejecutar_capturando(c);
            if ok {
                pasa += 1;
            } else {
                intentos.push((format!("a solas, intento {i}"), salida));
            }
        }
        let guardada = crate::historial::guardar_fallo(raiz, &f.describir(), &intentos).map_or_else(String::new, |p| format!(" Salida: {}", p.display()));
        let siempre = *veces == op.repetir && pasa == 0;
        let v = if siempre { Veredicto::Falla } else { Veredicto::Inestable };
        veredicto = veredicto.max(v);
        informe.push(if siempre {
            format!("FALLA SIEMPRE  {}  (en {veces} de {} ejecuciones y en las {REPETICIONES_AISLADAS} a solas).{guardada}", f.describir(), op.repetir)
        } else {
            format!(
                "INESTABLE      {}  (fallo en {veces} de {} ejecuciones; a solas paso {pasa} de {REPETICIONES_AISLADAS}). Sigue siendo un fallo: \
                 suele ser un plazo de reloj de pared o una dependencia del orden (RULES, regla 9).{guardada}",
                f.describir(),
                op.repetir
            )
        });
    }
    for l in &informe {
        eprintln!("{l}");
    }
    eprintln!("{nombre}: {} en {:.1} s", texto(veredicto), t.elapsed().as_secs_f64());
    veredicto
}

pub fn texto(v: Veredicto) -> &'static str {
    match v {
        Veredicto::Bien => "bien",
        Veredicto::Inestable => "INESTABLE (hay pruebas que fallan a veces: es un fallo)",
        Veredicto::Falla => "FALLO",
    }
}

/// [`cargo_test`] con el entorno de `op`.
fn orden(raiz: &Path, op: &Opciones) -> Command {
    let mut c = cargo_test(raiz);
    c.envs(op.entorno.iter().copied());
    c
}

/// `cargo test` sin las variables de las suites externas: las suites se miden aparte (`cargo x suites`),
/// no dentro de las pruebas normales, que asi tardan lo mismo con o sin ellas.
pub fn cargo_test(raiz: &Path) -> Command {
    let mut c = proceso::cargo(raiz);
    c.args(["test", "--locked", "-q"]);
    for s in crate::suites::SUITES {
        c.env_remove(s.variable);
    }
    c
}

#[cfg(test)]
mod pruebas {
    use super::*;

    const SALIDA: &str = r"   Compiling rsm-x v0.1.0
     Running unittests src\lib.rs (C:/t\debug\build\rsm-x/0aa\out\rsm_x-0aa.exe)

running 3 tests
...
test result: ok. 3 passed; 0 failed
     Running tests\media.rs (C:/t\debug\build\rsmium/2bb\out\media-2bb.exe)

running 2 tests
.F
failures:

---- killing_the_decoder_only_breaks_the_element stdout ----
thread 'x' panicked at crates\browser\tests\media.rs:709:5:
assertion failed

failures:
    killing_the_decoder_only_breaks_the_element

test result: FAILED. 1 passed; 1 failed
     Running unittests src\main.rs (C:/t\debug\build\rsm-xtask/3cc\out\xtask-3cc.exe)
test vigilar::pruebas::x ... FAILED
     Running tests\gpu.rs (C:/t\debug\build\rsmium/4dd\out\gpu-4dd.exe)
error: test failed, to rerun pass `-p rsmium --test gpu`
   Doc-tests rsm_js
---- crates\js\src\lib.rs - (line 11) stdout ----
error: 4 targets failed:
    `-p rsmium --test media`
    `-p rsm-xtask --bin xtask`
    `-p rsmium --test gpu`
";

    #[test]
    fn lee_fallos_con_su_objetivo() {
        let f = analizar_salida(SALIDA);
        let d: Vec<String> = f.iter().map(Fallo::describir).collect();
        assert_eq!(
            d,
            [
                "-p rsm-js --doc crates\\js\\src\\lib.rs - (line 11)",
                "-p rsm-xtask --bins vigilar::pruebas::x",
                "-p rsmium --test gpu (el objetivo entero)",
                "-p rsmium --test media killing_the_decoder_only_breaks_the_element",
            ]
        );
        let m = f.iter().find(|f| f.prueba.as_deref() == Some("killing_the_decoder_only_breaks_the_element")).unwrap();
        assert_eq!(m.argumentos(), ["-p", "rsmium", "--test", "media", "--", "--exact", "killing_the_decoder_only_breaks_the_element"]);
        let g = f.iter().find(|f| f.prueba.is_none()).unwrap();
        assert_eq!(g.argumentos(), ["-p", "rsmium", "--test", "gpu"]);
    }

    #[test]
    fn salida_breve_de_cargo() {
        // Con `-q` no hay lineas `Running`: el objetivo sale de la sugerencia de cargo.
        let s = "running 3 tests\n.F.\nminimos::a --- FAILED\nfailures:\n\n---- minimos::a stdout ----\npanico\n\nfailures:\n    minimos::a\n\ntest result: FAILED. 2 passed; 1 failed\nerror: test failed, to rerun pass `-p rsm-xtask --bin xtask`\nerror: test failed, to rerun pass `-p rsmium --test media`\nerror: 2 targets failed:\n    `-p rsm-xtask --bin xtask`\n    `-p rsmium --test media`\n";
        let f = analizar_salida(s);
        let d: Vec<String> = f.iter().map(Fallo::describir).collect();
        assert_eq!(d, ["-p rsm-xtask --bin xtask minimos::a", "-p rsmium --test media (el objetivo entero)"]);
        assert_eq!(f[0].argumentos(), ["-p", "rsm-xtask", "--bin", "xtask", "--", "--exact", "minimos::a"]);
    }

    #[test]
    fn sin_fallos_nada() {
        assert!(analizar_salida("     Running tests\\a.rs (x)\n\nrunning 1 test\n.\ntest result: ok.\n").is_empty());
    }

    #[test]
    fn opciones() {
        let a = |v: &[&str]| v.iter().map(|s| s.to_string()).collect::<Vec<_>>();
        let o = Opciones::de_argumentos(&a(&["completo", "--repetir", "3", "--procesos", "2"])).unwrap();
        assert_eq!((o.repetir, o.procesos), (3, Some(2)));
        assert!(Opciones::de_argumentos(&a(&["--repetir", "x"])).is_err());
        assert!(Opciones::de_argumentos(&a(&["--repetir"])).is_err());
    }

    #[test]
    fn el_entorno_llega_a_la_orden() {
        let op = Opciones { entorno: vec![("RSM_JS_ESTRES", "1")], ..Opciones::default() };
        let c = orden(&proceso::raiz(), &op);
        assert!(c.get_envs().any(|(k, v)| k == "RSM_JS_ESTRES" && v.is_some_and(|v| v == "1")));
    }

    #[test]
    fn captura_en_orden() {
        let mut c = proceso::programa(&std::env::var("CARGO").unwrap_or_else(|_| "cargo".into()));
        c.arg("--version");
        let (ok, s) = ejecutar_capturando(c);
        assert!(ok && s.starts_with("cargo "), "{s}");
    }

    #[test]
    fn paquetes_del_workspace_con_procesos() {
        let raiz = proceso::raiz();
        let g = Grafo::leer(&raiz).unwrap();
        let p = paquetes_con_procesos(&raiz, &g);
        assert!(p.contains("rsmium") && p.contains("rsm-sys"), "{p:?}");
        assert!(!p.contains("rsm-js") && !p.contains("rsm-css"), "{p:?}");
    }

    #[test]
    fn ranuras_excluyentes() {
        // Una ranura tomada no la puede tomar nadie mas hasta que se suelta.
        let dir = std::env::temp_dir().join(format!("rsm-ranuras-prueba-{}", std::process::id()));
        let a = tomar_ranura_en(&dir, 1).unwrap();
        let f = File::options().write(true).open(dir.join("ranura-0.lock")).unwrap();
        assert!(f.try_lock().is_err());
        drop(a);
        assert!(f.try_lock().is_ok());
        drop(f);
        let _ = std::fs::remove_dir_all(&dir);
    }
}
