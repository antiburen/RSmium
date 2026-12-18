//! Corredor de pruebas propio: compila con cargo y ejecuta los binarios de pruebas en paralelo.
//!
//! Orden: primero lo que fallo hace poco, despues los crates tocados y el resto de mas largo a mas
//! corto segun el historial (asi el reparto en paralelo termina antes). Las pruebas que lanzan
//! procesos (renderers, GPU, medios) van despues, una a una y solas. Cada resultado va al historial.
//! Las pruebas de documentacion las sigue ejecutando cargo.

use crate::ejecucion::{self, Opciones, Veredicto};
use crate::grafo::Grafo;
use crate::historial::{self, Registro};
use crate::json;
use crate::proceso;
use std::collections::{BTreeMap, BTreeSet, VecDeque};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::Mutex;
use std::time::Instant;

#[derive(Debug, Clone, PartialEq)]
pub struct Tarea {
    pub paquete: String,
    /// `--lib`, `--bin x` o `--test x`.
    pub objetivo: Vec<String>,
    pub exe: PathBuf,
    pub dir: PathBuf,
    pub procesos: bool,
}

impl Tarea {
    pub fn clave(&self) -> String {
        format!("{} {}", self.paquete, self.objetivo.join(" "))
    }
}

/// Lee los artefactos de pruebas de la salida JSON de `cargo test --no-run --message-format=json`.
pub fn artefactos(salida: &str, raiz: &Path, g: &Grafo) -> Vec<Tarea> {
    let por_dir: BTreeMap<String, &str> = g.crates.values().map(|c| (c.dir.clone(), c.nombre.as_str())).collect();
    let mut out = Vec::new();
    for l in salida.lines() {
        let Some(j) = json::leer(l) else { continue };
        if j.get("reason").and_then(json::Json::cad) != Some("compiler-artifact") {
            continue;
        }
        if j.get("profile").and_then(|p| p.get("test")).and_then(json::Json::bool) != Some(true) {
            continue;
        }
        let Some(exe) = j.get("executable").and_then(json::Json::cad) else { continue };
        let Some(t) = j.get("target") else { continue };
        let nombre = t.get("name").and_then(json::Json::cad).unwrap_or("");
        let objetivo = match t.get("kind").and_then(|k| k.arr().first()).and_then(json::Json::cad) {
            Some("lib") => vec!["--lib".to_string()],
            Some("bin") => vec!["--bin".to_string(), nombre.to_string()],
            Some("test") => vec!["--test".to_string(), nombre.to_string()],
            _ => continue,
        };
        let manifiesto = j.get("manifest_path").and_then(json::Json::cad).unwrap_or("");
        let dir = proceso::relativa(raiz, manifiesto).trim_end_matches("Cargo.toml").trim_end_matches('/').to_string();
        let Some(paquete) = por_dir.get(&dir) else { continue };
        out.push(Tarea { paquete: paquete.to_string(), objetivo, exe: PathBuf::from(exe), dir: raiz.join(&dir), procesos: false });
    }
    out
}

/// Ordena: fallos recientes, crates tocados y de mas largo a mas corto.
pub fn ordenar(tareas: &mut [Tarea], resumen: &BTreeMap<String, historial::Resumen>, tocados: &BTreeSet<String>) {
    tareas.sort_by(|a, b| {
        let ra = resumen.get(&a.clave()).cloned().unwrap_or_default();
        let rb = resumen.get(&b.clave()).cloned().unwrap_or_default();
        let clave = |t: &Tarea, r: &historial::Resumen| (r.fallos_recientes > 0, tocados.contains(&t.paquete));
        clave(b, &rb).cmp(&clave(a, &ra)).then(rb.duracion.total_cmp(&ra.duracion)).then(a.clave().cmp(&b.clave()))
    });
}

/// Resultado de un binario de pruebas.
#[derive(Debug, Clone, Default)]
pub struct Resultado {
    pub ok: bool,
    pub segundos: f64,
    pub pruebas: u32,
    pub fallos: Vec<String>,
    pub salida: String,
}

pub fn leer_resultado(salida: &str, ok: bool) -> (u32, Vec<String>) {
    let mut pruebas = 0;
    let mut fallos = BTreeSet::new();
    for l in salida.lines() {
        let t = l.trim();
        if let Some(r) = t.strip_prefix("test result: ") {
            // `ok. 9 passed; 1 failed; ...`
            for parte in r.split(';') {
                let p: Vec<&str> = parte.split_whitespace().collect();
                if let Some(i) = p.iter().position(|x| *x == "passed" || *x == "failed") {
                    pruebas += p.get(i.wrapping_sub(1)).and_then(|n| n.parse::<u32>().ok()).unwrap_or(0);
                }
            }
        } else if let Some(n) = t.strip_prefix("test ").and_then(|r| r.strip_suffix(" ... FAILED")) {
            fallos.insert(n.to_string());
        } else if let Some(n) = t.strip_prefix("---- ").and_then(|r| r.strip_suffix(" stdout ----")) {
            fallos.insert(n.to_string());
        }
    }
    let _ = ok;
    (pruebas, fallos.into_iter().collect())
}

fn ejecutar_binario(t: &Tarea, extra: &[String], hilos: Option<usize>) -> Resultado {
    let mut c = proceso::programa(&t.exe.to_string_lossy());
    c.current_dir(&t.dir).env("CARGO_MANIFEST_DIR", &t.dir).env("CARGO_PKG_NAME", &t.paquete).args(extra);
    if let Some(h) = hilos {
        c.arg(format!("--test-threads={h}"));
    }
    for s in crate::suites::SUITES {
        c.env_remove(s.variable);
    }
    let inicio = Instant::now();
    let (ok, salida) = capturar_combinado(c);
    let (pruebas, fallos) = leer_resultado(&salida, ok);
    Resultado { ok, segundos: inicio.elapsed().as_secs_f64(), pruebas, fallos, salida }
}

/// Como `ejecucion::ejecutar_capturando`, pero sin repetir la salida en la terminal.
fn capturar_combinado(mut c: Command) -> (bool, String) {
    let Ok((lector, escritor)) = std::io::pipe() else { return (false, String::new()) };
    let Ok(copia) = escritor.try_clone() else { return (false, String::new()) };
    c.stdin(Stdio::null()).stdout(copia).stderr(escritor);
    let hijo = c.spawn();
    drop(c);
    let Ok(mut hijo) = hijo else { return (false, "no se pudo ejecutar".into()) };
    let mut s = String::new();
    let _ = std::io::Read::read_to_string(&mut { lector }, &mut s);
    (hijo.wait().is_ok_and(|e| e.success()), s)
}

pub fn trabajadores_por_omision() -> usize {
    std::thread::available_parallelism().map_or(2, |n| (n.get() / 4).clamp(1, 4))
}

/// Compila y ejecuta las pruebas de `seleccion` (argumentos de paquete para cargo).
pub fn probar(raiz: &Path, nombre: &str, seleccion: &[String], tocados: &BTreeSet<String>, op: &Opciones, paralelo: usize) -> Veredicto {
    let t0 = Instant::now();
    let g = match Grafo::leer(raiz) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("{e}");
            return Veredicto::Falla;
        }
    };
    eprintln!("==> {nombre}: compilar");
    let mut c = proceso::cargo(raiz);
    c.args(["test", "--locked", "--no-run", "--message-format=json-render-diagnostics"])
        .args(seleccion)
        .stdin(Stdio::null())
        .stderr(Stdio::inherit())
        .stdout(Stdio::piped());
    let salida = match c.output() {
        Ok(o) if o.status.success() => String::from_utf8_lossy(&o.stdout).into_owned(),
        _ => {
            eprintln!("{nombre}: no compila");
            return Veredicto::Falla;
        }
    };
    let mut tareas = artefactos(&salida, raiz, &g);
    let con_procesos = ejecucion::paquetes_con_procesos(raiz, &g);
    for t in &mut tareas {
        t.procesos = con_procesos.contains(&t.paquete);
    }
    let regs = historial::leer(raiz);
    let resumen = historial::resumir(&regs);
    ordenar(&mut tareas, &resumen, tocados);
    let previsto: f64 = tareas.iter().map(|t| resumen.get(&t.clave()).map_or(0.0, |r| r.duracion)).sum();
    eprintln!(
        "==> {nombre}: {} binarios de pruebas con {paralelo} trabajador(es){}",
        tareas.len(),
        if previsto > 0.0 { format!(" (historial: {previsto:.0} s en serie)") } else { String::new() }
    );

    let mut veredicto = Veredicto::Bien;
    let mut registros = Vec::new();
    for vuelta in 1..=op.repetir {
        // Primero, en paralelo, lo que no lanza procesos; despues, una a una y sin nada mas corriendo, las
        // pruebas que lanzan procesos (las mas sensibles a la carga: NORMAS, regla 9).
        let resultados: Mutex<Vec<(Tarea, Resultado)>> = Mutex::new(Vec::new());
        for (fase, hilos) in [(false, paralelo.max(1)), (true, 1)] {
            let cola = Mutex::new(tareas.iter().filter(|t| t.procesos == fase).cloned().collect::<VecDeque<Tarea>>());
            let _ranura = if fase { op.procesos.and_then(|_| ejecucion::tomar_ranura(op.ranuras)) } else { None };
            std::thread::scope(|s| {
                for _ in 0..hilos {
                    s.spawn(|| {
                        // El candado se suelta dentro del cierre: la tarea corre sin el.
                        while let Some(t) = cola.lock().ok().and_then(|mut q| q.pop_front()) {
                            let r = ejecutar_binario(&t, &[], if t.procesos { op.procesos } else { None });
                            eprintln!("  {}  {:6.1} s  {} ({} pruebas)", if r.ok { "bien " } else { "FALLO" }, r.segundos, t.clave(), r.pruebas);
                            if !r.ok {
                                let cola_salida: Vec<&str> = r.salida.lines().rev().take(40).collect();
                                eprintln!("{}", cola_salida.into_iter().rev().collect::<Vec<_>>().join("\n"));
                            }
                            if let Ok(mut v) = resultados.lock() {
                                v.push((t, r));
                            }
                        }
                    });
                }
            });
        }
        let resultados = resultados.into_inner().unwrap_or_default();
        for (t, r) in resultados {
            let mut res = "bien";
            if !r.ok {
                // Se repite a solas: lo que entonces pasa es inestable.
                let nombres: Vec<Option<String>> = if r.fallos.is_empty() { vec![None] } else { r.fallos.iter().cloned().map(Some).collect() };
                let mut siempre = false;
                for n in &nombres {
                    let extra: Vec<String> = n.iter().flat_map(|n| ["--exact".to_string(), n.clone()]).collect();
                    let que = n.as_deref().unwrap_or("(el binario entero)");
                    // La salida de cada intento fallido se guarda: sin ella, de una inestable solo
                    // quedaria el nombre.
                    let mut intentos = vec![("con las demas".to_string(), r.salida.clone())];
                    let mut pasa = 0;
                    for i in 1..=ejecucion::REPETICIONES_AISLADAS {
                        let a = ejecutar_binario(&t, &extra, if t.procesos { Some(1) } else { None });
                        if a.ok {
                            pasa += 1;
                        } else {
                            intentos.push((format!("a solas, intento {i}"), a.salida));
                        }
                    }
                    let salida = historial::guardar_fallo(raiz, &format!("{} {que}", t.clave()), &intentos)
                        .map_or_else(String::new, |p| format!(" Salida: {}", p.display()));
                    if pasa == 0 {
                        siempre = true;
                        eprintln!("FALLA SIEMPRE  {} {que}.{salida}", t.clave());
                    } else {
                        eprintln!(
                            "INESTABLE      {} {que} (a solas paso {pasa} de {}). Sigue siendo un fallo (NORMAS, regla 9).{salida}",
                            t.clave(),
                            ejecucion::REPETICIONES_AISLADAS
                        );
                    }
                }
                res = if siempre { "falla" } else { "inestable" };
                veredicto = veredicto.max(if siempre { Veredicto::Falla } else { Veredicto::Inestable });
            }
            registros.push(Registro {
                t: historial::ahora(),
                clave: t.clave(),
                segundos: r.segundos,
                pruebas: r.pruebas,
                resultado: res.into(),
                fallos: r.fallos,
            });
        }
        if op.repetir > 1 {
            eprintln!("<== vuelta {vuelta} de {}", op.repetir);
        }
    }
    historial::anadir(raiz, &registros);
    // Pruebas de documentacion: solo cargo sabe ejecutarlas.
    let mut doc = vec!["--doc".to_string()];
    doc.extend(seleccion.iter().cloned());
    let v_doc = ejecucion::probar(raiz, &format!("{nombre}: documentacion"), &doc, None, false, &Opciones { repetir: 1, ..op.clone() });
    veredicto = veredicto.max(v_doc);
    eprintln!("{nombre}: {} en {:.1} s", ejecucion::texto(veredicto), t0.elapsed().as_secs_f64());
    veredicto
}

#[cfg(test)]
mod pruebas {
    use super::*;
    use crate::grafo::Crate;

    fn tarea(p: &str, o: &[&str]) -> Tarea {
        Tarea { paquete: p.into(), objetivo: o.iter().map(|s| s.to_string()).collect(), exe: PathBuf::new(), dir: PathBuf::new(), procesos: false }
    }

    #[test]
    fn artefactos_de_cargo() {
        let raiz = PathBuf::from("C:/r");
        let mut g = Grafo::default();
        g.crates.insert("rsm-js".into(), Crate { nombre: "rsm-js".into(), dir: "crates/js".into(), deps: Default::default(), normales: Default::default() });
        let salida = [
            r#"{"reason":"compiler-artifact","manifest_path":"C:\\r\\crates\\js\\Cargo.toml","target":{"kind":["lib"],"name":"rsm_js"},"profile":{"test":true},"executable":"C:\\t\\rsm_js-1.exe"}"#,
            r#"{"reason":"compiler-artifact","manifest_path":"C:\\r\\crates\\js\\Cargo.toml","target":{"kind":["test"],"name":"lang"},"profile":{"test":true},"executable":"C:\\t\\lang-2.exe"}"#,
            r#"{"reason":"compiler-artifact","manifest_path":"C:\\r\\crates\\js\\Cargo.toml","target":{"kind":["lib"],"name":"rsm_js"},"profile":{"test":false},"executable":null}"#,
            r#"{"reason":"build-finished","success":true}"#,
            "texto que no es json",
        ]
        .join("\n");
        let t = artefactos(&salida, &raiz, &g);
        assert_eq!(t.iter().map(Tarea::clave).collect::<Vec<_>>(), ["rsm-js --lib", "rsm-js --test lang"]);
        assert_eq!(t[1].dir, raiz.join("crates/js"));
    }

    #[test]
    fn orden_por_fallos_tocados_y_duracion() {
        let mut v = vec![tarea("a", &["--lib"]), tarea("b", &["--lib"]), tarea("c", &["--lib"]), tarea("d", &["--lib"])];
        let mut r = BTreeMap::new();
        r.insert("a --lib".to_string(), historial::Resumen { duracion: 1.0, ..Default::default() });
        r.insert("b --lib".to_string(), historial::Resumen { duracion: 50.0, ..Default::default() });
        r.insert("c --lib".to_string(), historial::Resumen { duracion: 2.0, fallos_recientes: 1, ..Default::default() });
        let tocados: BTreeSet<String> = ["d".to_string()].into();
        ordenar(&mut v, &r, &tocados);
        assert_eq!(v.iter().map(|t| t.paquete.as_str()).collect::<Vec<_>>(), ["c", "d", "b", "a"]);
    }

    #[test]
    fn lee_resultados_de_libtest() {
        let s = "running 3 tests\ntest a ... ok\ntest b ... FAILED\ntest c ... ok\n\nfailures:\n\n---- b stdout ----\npanico\n\ntest result: FAILED. 2 passed; 1 failed; 0 ignored; 0 measured; 0 filtered out; finished in 0.01s\n";
        assert_eq!(leer_resultado(s, false), (3, vec!["b".to_string()]));
        assert_eq!(leer_resultado("test result: ok. 9 passed; 0 failed; 1 ignored", true), (9, vec![]));
    }
}
