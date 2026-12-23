//! Suites externas (test262, web-platform-tests, html5lib): ejecucion y lectura de sus cifras.
//!
//! No se cambia ningun arnes: se ejecutan como siempre y se lee la salida que ya imprimen. Las
//! carpetas de las suites vienen de variables de entorno; si falta una, la suite se omite.
//! Un arnes nuevo puede ademas imprimir lineas `SUITE <suite> <clave> <valor>`, que se recogen
//! sin tocar este archivo.

use crate::minimos::Tabla;
use crate::proceso;
use std::collections::BTreeSet;
use std::ffi::OsStr;
use std::path::{Path, PathBuf};
use std::process::Command;

/// Lee las cifras de la salida de una suite: (clave, valor) para las claves pedidas.
type Lector = fn(&str, &[String]) -> Vec<(String, u64)>;

pub struct Suite {
    pub nombre: &'static str,
    /// Variable de entorno con la carpeta de la suite.
    pub variable: &'static str,
    pub descripcion: &'static str,
    /// `cargo` con los argumentos que la ejecutan.
    argumentos: &'static [&'static str],
    /// Si las claves son carpetas de WPT que se pasan en `RSM_WPT_DIRS`.
    carpetas_wpt: bool,
    /// Lee las cifras de la salida para las claves pedidas.
    leer: Lector,
}

pub const SUITES: &[Suite] = &[
    Suite {
        nombre: "test262",
        variable: "RSM_TEST262_DIR",
        descripcion: "test262 (tc39): `aplicables` (language, built-ins, annexB) e `intl402`",
        argumentos: &["run", "--locked", "-q", "-p", "rsm-js", "--example", "test262", "--", "{dir}"],
        carpetas_wpt: false,
        leer: leer_test262,
    },
    Suite {
        nombre: "wpt-webapi",
        variable: "RSM_WPT_DIR",
        descripcion: "web-platform-tests en el arnes de rsm-webapi, por carpeta (subpruebas superadas)",
        argumentos: &["test", "--locked", "-q", "-p", "rsm-webapi", "--test", "wpt", "--", "--nocapture"],
        carpetas_wpt: true,
        leer: leer_wpt,
    },
    Suite {
        nombre: "wpt-engine",
        variable: "RSM_WPT_DIR",
        descripcion: "web-platform-tests a traves del motor (lienzos, imagenes, medios, workers), por carpeta: subpruebas superadas en los archivos que terminan",
        argumentos: &["test", "--locked", "-q", "-p", "rsm-engine", "--test", "wpt", "--", "--nocapture"],
        carpetas_wpt: true,
        leer: leer_wpt,
    },
    Suite {
        nombre: "wpt-browser",
        variable: "RSM_WPT_DIR",
        descripcion: "web-platform-tests en los procesos del navegador, con los marcos cargados de verdad, por carpeta: subpruebas superadas en los archivos que terminan",
        argumentos: &["test", "--locked", "-q", "-p", "rsmium", "--test", "wpt", "--", "web_platform_tests", "--exact", "--nocapture"],
        carpetas_wpt: true,
        leer: leer_wpt,
    },
    Suite {
        nombre: "html5lib",
        variable: "RSM_HTML5LIB_DIR",
        descripcion: "html5lib-tests: `tokenizador` y `arbol`",
        argumentos: &["test", "--locked", "-q", "-p", "rsm-html", "--test", "html5lib", "--", "--nocapture"],
        carpetas_wpt: false,
        leer: leer_html5lib,
    },
    Suite {
        nombre: "codec-opus",
        variable: "RSM_OPUS_VECTORES",
        descripcion: "vectores oficiales de Opus (RFC 8251): `vectores` conformes; la cifra la dan lineas `SUITE`",
        argumentos: &["test", "--locked", "-q", "--release", "-p", "rsm-codecs", "official_vectors", "--", "--nocapture"],
        carpetas_wpt: false,
        leer: leer_solo_genericas,
    },
    Suite {
        nombre: "webgl-khronos",
        variable: "WEBGL_CTS_DIR",
        descripcion: "suite de Khronos de WebGL 1 (`conformance/`) por el motor, en WARP: `comprobaciones` superadas y `archivos` sin fallos",
        argumentos: &["test", "--locked", "-q", "--release", "-p", "rsm-engine", "--test", "webgl_cts", "khronos_webgl1_conformance", "--", "--nocapture"],
        carpetas_wpt: false,
        leer: leer_solo_genericas,
    },
    Suite {
        nombre: "webgl2-khronos",
        variable: "WEBGL_CTS_DIR",
        descripcion: "suite de Khronos de WebGL 2 (`conformance2/`) por el motor, en WARP: `comprobaciones` superadas y `archivos` sin fallos",
        argumentos: &["test", "--locked", "-q", "--release", "-p", "rsm-engine", "--test", "webgl_cts", "khronos_webgl2_conformance", "--", "--nocapture"],
        carpetas_wpt: false,
        leer: leer_solo_genericas,
    },
    Suite {
        nombre: "wasm-spec",
        variable: "RSM_WASM_SPEC_DIR",
        descripcion: "suite oficial de WebAssembly (`test/core` y `test/legacy` de WebAssembly/spec): asertos superados; la cifra la dan lineas `SUITE`",
        argumentos: &["run", "--locked", "-q", "--release", "-p", "rsm-wasm", "--example", "wast", "--", "{dir}"],
        carpetas_wpt: false,
        leer: leer_solo_genericas,
    },
    Suite {
        nombre: "wasm-threads",
        variable: "RSM_WASM_THREADS_DIR",
        descripcion: "suite de hilos de WebAssembly (`test/core/threads` de WebAssembly/threads: atomicas, wait/notify y modelos de memoria con varios hilos): asertos superados; la cifra la dan lineas `SUITE`",
        argumentos: &["run", "--locked", "-q", "--release", "-p", "rsm-wasm", "--example", "wast", "--", "{dir}"],
        carpetas_wpt: false,
        leer: leer_solo_genericas,
    },
    Suite {
        nombre: "crypto-vectores",
        variable: "RSM_WYCHEPROOF_DIR",
        descripcion: "vectores de Wycheproof por la interfaz de WebCrypto de rsm-crypto: casos conformes por familia; la cifra la dan lineas `SUITE`",
        argumentos: &["test", "--locked", "-q", "-p", "rsm-crypto", "--test", "wycheproof", "--", "--nocapture"],
        carpetas_wpt: false,
        leer: leer_solo_genericas,
    },
    Suite {
        nombre: "pdfjs",
        variable: "RSM_PDFJS_DIR",
        descripcion: "corpus de pruebas de pdf.js (`test/pdfs`, Apache 2.0) por rsm-pdf: archivos procesados sin panico y dentro de su presupuesto; la cifra la dan lineas `SUITE`",
        argumentos: &["test", "--locked", "-q", "--release", "-p", "rsm-pdf", "--test", "corpus", "--", "--nocapture"],
        carpetas_wpt: false,
        leer: leer_solo_genericas,
    },
    Suite {
        nombre: "codec-vp9",
        variable: "RSM_VP9_VECTORES",
        descripcion: "vectores oficiales de VP9 perfil 0: `vectores` conformes bit a bit; la cifra la dan lineas `SUITE`",
        argumentos: &["test", "--locked", "-q", "--release", "-p", "rsm-codecs", "official_vectors", "--", "--nocapture"],
        carpetas_wpt: false,
        leer: leer_solo_genericas,
    },
];

fn cifra(s: &str) -> Option<u64> {
    s.split('/').next()?.trim().parse().ok()
}

/// Suites cuyas cifras salen solo de lineas `SUITE` (se recogen aparte).
fn leer_solo_genericas(_: &str, _: &[String]) -> Vec<(String, u64)> {
    Vec::new()
}

fn leer_test262(salida: &str, _: &[String]) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    for l in salida.lines() {
        if let Some(r) = l.strip_prefix("APLICABLES ") {
            out.extend(cifra(r).map(|v| ("aplicables".to_string(), v)));
        } else if let Some(r) = l.strip_prefix("INTL402 APLICABLES ") {
            out.extend(cifra(r).map(|v| ("intl402".to_string(), v)));
        }
    }
    out
}

/// Lineas `carpeta superadas/total ...`; cada clave suma su carpeta y las de debajo.
fn leer_wpt(salida: &str, claves: &[String]) -> Vec<(String, u64)> {
    let mut sumas = vec![(0u64, false); claves.len()];
    for l in salida.lines() {
        let mut it = l.split_whitespace();
        let (Some(dir), Some(pt)) = (it.next(), it.next()) else { continue };
        if dir == "TOTAL" || !pt.contains('/') {
            continue;
        }
        // Algunas lineas alinean con espacios: `dom   12/  20` deja la cifra total aparte.
        let Some(p) = cifra(pt) else { continue };
        for (i, k) in claves.iter().enumerate() {
            if dir == k || dir.strip_prefix(k.as_str()).is_some_and(|r| r.starts_with('/')) {
                sumas[i].0 += p;
                sumas[i].1 = true;
            }
        }
    }
    claves.iter().zip(sumas).filter(|(_, (_, visto))| *visto).map(|(k, (v, _))| (k.clone(), v)).collect()
}

fn leer_html5lib(salida: &str, _: &[String]) -> Vec<(String, u64)> {
    let mut out = Vec::new();
    for l in salida.lines() {
        if let Some(r) = l.strip_prefix("TOKENIZER: ") {
            out.extend(cifra(r).map(|v| ("tokenizador".to_string(), v)));
        } else if let Some(r) = l.strip_prefix("TREE: ") {
            out.extend(cifra(r).map(|v| ("arbol".to_string(), v)));
        }
    }
    out
}

/// Lineas genericas `SUITE <suite> <clave> <valor>`.
fn leer_genericas(salida: &str) -> Vec<(String, String, u64)> {
    salida
        .lines()
        .filter_map(|l| {
            let p: Vec<&str> = l.strip_prefix("SUITE ")?.split_whitespace().collect();
            let [s, k, v] = p.as_slice() else { return None };
            Some((s.to_string(), k.to_string(), v.parse().ok()?))
        })
        .collect()
}

#[derive(Debug, Default)]
pub struct Ejecucion {
    pub resultados: Tabla,
    /// (suite, clave) que no se pudieron medir porque falta la suite o su carpeta.
    pub omitidas: BTreeSet<(String, String)>,
    /// Suites que fallaron al ejecutarse (no compilan, panico del arnes...).
    pub errores: Vec<String>,
}

/// La carpeta de una suite, si su variable indica una.
pub fn carpeta(s: &Suite) -> Option<PathBuf> {
    std::env::var_os(s.variable).map(PathBuf::from).filter(|d| d.is_dir())
}

/// La orden que ejecuta `s` con la carpeta `dir`; con `compilar`, la que solo compila lo que necesita.
pub fn orden(raiz: &Path, s: &Suite, dir: &Path, compilar: bool) -> Command {
    let mut c = proceso::cargo(raiz);
    let hasta = s.argumentos.iter().position(|a| *a == "--").unwrap_or(s.argumentos.len());
    if compilar {
        match s.argumentos.first() {
            Some(&"run") => c.arg("build").args(&s.argumentos[1..hasta]),
            _ => c.args(&s.argumentos[..hasta]).arg("--no-run"),
        };
    } else {
        for a in s.argumentos {
            c.arg(if *a == "{dir}" { dir.as_os_str() } else { OsStr::new(a) });
        }
    }
    c
}

/// Ejecuta `s` para las claves dadas (las de WPT dicen que carpetas se corren). Devuelve si
/// termino bien, las cifras y la salida.
pub fn medir(raiz: &Path, s: &Suite, dir: &Path, claves: &[String], hilos: Option<usize>) -> (bool, Tabla, String) {
    let mut c = orden(raiz, s, dir, false);
    if s.carpetas_wpt {
        c.env("RSM_WPT_DIRS", claves.join(","));
    }
    if let Some(n) = hilos
        && std::env::var_os("RSM_WPT_HILOS").is_none()
    {
        c.env("RSM_WPT_HILOS", n.to_string());
    }
    let (ok, salida) = proceso::capturar(&mut c);
    let mut r = Tabla::new();
    for (k, v) in (s.leer)(&salida, claves) {
        r.insert((s.nombre.to_string(), k), v);
    }
    for (su, k, v) in leer_genericas(&salida) {
        r.insert((su, k), v);
    }
    (ok, r, salida)
}

/// Las claves de `minimos` de una suite que se pueden medir en `dir` (carpetas de la suite o, para
/// las cifras propias de un archivo, el archivo); el resto va a `omitidas`.
pub fn claves(minimos: &Tabla, s: &Suite, dir: Option<&Path>, omitidas: &mut BTreeSet<(String, String)>) -> Vec<String> {
    let todas = minimos.keys().filter(|(su, _)| su == s.nombre).map(|(_, k)| k.clone());
    let (medibles, fuera): (Vec<String>, Vec<String>) = todas.partition(|k| dir.is_some_and(|d| !s.carpetas_wpt || d.join(k).exists()));
    omitidas.extend(fuera.into_iter().map(|k| (s.nombre.to_string(), k)));
    medibles
}

/// Ejecuta las suites disponibles. `minimos` dice que claves de WPT se miden.
pub fn ejecutar(raiz: &Path, minimos: &Tabla, solo: Option<&str>) -> Ejecucion {
    let mut e = Ejecucion::default();
    for s in SUITES {
        if solo.is_some_and(|x| x != s.nombre) {
            continue;
        }
        let dir = carpeta(s);
        let mut fuera = BTreeSet::new();
        let medir_claves = claves(minimos, s, dir.as_deref(), &mut fuera);
        let Some(dir) = dir else {
            eprintln!("--- {}: omitida ({} no indica una carpeta)", s.nombre, s.variable);
            e.omitidas.extend(fuera);
            continue;
        };
        for (_, k) in &fuera {
            eprintln!("--- {}: {k} omitida (no esta en {})", s.nombre, s.variable);
        }
        e.omitidas.extend(fuera);
        if s.carpetas_wpt && medir_claves.is_empty() {
            continue;
        }
        eprintln!("==> suite {} ({})", s.nombre, s.descripcion);
        let t = std::time::Instant::now();
        let (ok, resultados, salida) = medir(raiz, s, &dir, &medir_claves, None);
        eprintln!("<== suite {}: {} en {:.0} s", s.nombre, if ok { "terminada" } else { "FALLO" }, t.elapsed().as_secs_f64());
        if !ok {
            eprintln!("{}", cola(&salida));
            e.errores.push(s.nombre.to_string());
        }
        e.resultados.extend(resultados);
    }
    e
}

/// Las ultimas lineas de una salida, para decir por que fallo.
pub fn cola(salida: &str) -> String {
    let v: Vec<&str> = salida.lines().rev().take(30).collect();
    v.into_iter().rev().collect::<Vec<_>>().join("\n")
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn test262() {
        let s = "built-ins/Array     100/   101  omitidos     3\nAPLICABLES 40193/40299 = 99.74%\nTOTAL (omitidos cuentan como fallo) 40193/48997 = 82.03%\nINTL402 APLICABLES 1007/1075 = 93.67%\nINTL402 TOTAL (omitidos cuentan como fallo) 1007/3421 = 29.44%\n";
        assert_eq!(leer_test262(s, &[]), [("aplicables".to_string(), 40193), ("intl402".to_string(), 1007)]);
    }

    #[test]
    fn wpt_por_carpeta() {
        let s = "IndexedDB                                  1200/  1250 subpruebas ( 96.0 %), archivos\nIndexedDB/resources                         128/   147 subpruebas\ndom                                          10/    20 subpruebas\ndom/nodes                                     5/    10 subpruebas\ndomparsing                                    7/     9 subpruebas\nhtml/dom                                      3/     3 (100.0 %)\nTOTAL 1353/1439 subpruebas\n";
        let claves: Vec<String> = ["IndexedDB", "dom", "html/dom", "workers"].iter().map(|s| s.to_string()).collect();
        assert_eq!(leer_wpt(s, &claves), [("IndexedDB".to_string(), 1328), ("dom".to_string(), 15), ("html/dom".to_string(), 3)]);
    }

    #[test]
    fn html5lib_y_genericas() {
        let s = "TOKENIZER: 7042/7042 (100.00%), 0 pruebas omitidas\nTREE: 1788/1792 (99.78%)\nSUITE codec-png conformes 162\nSUITE mal\n";
        assert_eq!(leer_html5lib(s, &[]), [("tokenizador".to_string(), 7042), ("arbol".to_string(), 1788)]);
        assert_eq!(leer_genericas(s), [("codec-png".to_string(), "conformes".to_string(), 162)]);
    }

    #[test]
    fn nombres_unicos() {
        let n: BTreeSet<&str> = SUITES.iter().map(|s| s.nombre).collect();
        assert_eq!(n.len(), SUITES.len());
    }
}
