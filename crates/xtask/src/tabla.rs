//! `cargo x tabla`: toda la tabla de minimos en una orden. Compila primero, reparte las suites en
//! partes que corren a la vez, repite a solas la parte que baja (una cifra que solo baja con la
//! maquina cargada es inestable, no una regresion) y solo dice lo que esta por debajo.

use crate::minimos::{self, Tabla};
use crate::{proceso, suites};
use std::collections::BTreeSet;
use std::path::{Path, PathBuf};
use std::sync::Mutex;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::Instant;

/// Partes a la vez si no se pide otra cosa (la maquina suele compartirse).
const PARALELO: usize = 4;

/// Partes de las suites que se reparten por claves, de la mas larga a la mas corta; con `true`, van
/// tambien en la pasada rapida (menos de diez minutos, ya compilado: donde han caido las
/// regresiones). Las claves que no esten en ninguna forman una parte mas, asi que una carpeta nueva
/// no se queda sin medir.
const PARTES: &[(&str, bool, &[&str])] = &[
    ("wpt-engine", false, &["encoding"]),
    ("wpt-engine", false, &["fetch", "xhr", "url", "streams", "websockets", "workers"]),
    ("wpt-engine", false, &["custom-elements", "shadow-dom", "web-animations", "html/webappapis", "pointerevents", "uievents"]),
    (
        "wpt-engine",
        true,
        &["css/cssom", "css/cssom-view", "intersection-observer", "resize-observer", "media-source", "html/semantics/embedded-content/media-elements"],
    ),
    ("wpt-webapi", false, &["html/dom", "html/dom/reflection-original.html"]),
    ("wpt-webapi", false, &["IndexedDB", "dom", "domparsing"]),
];

/// Suites enteras que tambien van en la pasada rapida.
const RAPIDAS: &[&str] = &["wasm-spec", "pdfjs"];

/// Suites que se reparten primero por ser las largas.
const LARGAS: &[&str] = &["test262"];

#[derive(Debug, PartialEq)]
struct Parte {
    suite: &'static str,
    claves: Vec<String>,
}

/// Reparte `claves` (las medibles de `suite`) en las partes de esta pasada.
fn repartir(suite: &'static str, claves: &[String], rapida: bool) -> Vec<Parte> {
    let mut quedan: BTreeSet<&String> = claves.iter().collect();
    let mut out = Vec::new();
    for (_, en_rapida, grupo) in PARTES.iter().filter(|p| p.0 == suite) {
        let suyas: Vec<String> = claves.iter().filter(|k| grupo.contains(&k.as_str())).cloned().collect();
        for k in &suyas {
            quedan.remove(k);
        }
        if !suyas.is_empty() && (*en_rapida || !rapida) {
            out.push(Parte { suite, claves: suyas });
        }
    }
    let entera = !PARTES.iter().any(|p| p.0 == suite);
    let va = if rapida { entera && RAPIDAS.contains(&suite) } else { entera || !quedan.is_empty() };
    if va && !claves.is_empty() {
        out.push(Parte { suite, claves: quedan.into_iter().cloned().collect() });
    }
    out
}

/// Lo que una parte dice que esta mal: cifras por debajo de su minimo o que no salieron.
fn faltas(minimos: &Tabla, parte: &Parte, r: &Tabla) -> Vec<(String, Option<u64>, u64)> {
    minimos
        .iter()
        .filter(|((s, k), _)| s == parte.suite && parte.claves.contains(k))
        .filter_map(|((_, k), &m)| {
            let v = r.get(&(parte.suite.to_string(), k.clone())).copied();
            v.is_none_or(|v| v < m).then(|| (k.clone(), v, m))
        })
        .collect()
}

fn cifra(v: Option<u64>) -> String {
    v.map_or_else(|| "sin dato".into(), |v| v.to_string())
}

struct Contexto<'a> {
    raiz: &'a Path,
    registros: PathBuf,
    hilos: usize,
}

impl Contexto<'_> {
    fn correr(&self, parte: &Parte, nombre: &str) -> (bool, Tabla) {
        let Some(s) = suites::SUITES.iter().find(|s| s.nombre == parte.suite) else { return (false, Tabla::new()) };
        let Some(dir) = suites::carpeta(s) else { return (false, Tabla::new()) };
        let (ok, r, salida) = suites::medir(self.raiz, s, &dir, &parte.claves, Some(self.hilos));
        let registro = self.registros.join(format!("{nombre}.log"));
        if let Err(e) = std::fs::write(&registro, &salida) {
            eprintln!("{}: {e}", registro.display());
        }
        if !ok {
            eprintln!("{}", suites::cola(&salida));
        }
        (ok, r)
    }
}

pub fn ejecutar(raiz: &Path, rapida: bool, paralelo: Option<&str>, salida: Option<&str>) -> bool {
    let inicio = Instant::now();
    let texto = std::fs::read_to_string(raiz.join(minimos::ARCHIVO)).unwrap_or_default();
    let tabla = match minimos::leer(&texto) {
        Ok(t) => t,
        Err(e) => {
            eprintln!("{}: {e}", minimos::ARCHIVO);
            return false;
        }
    };
    let paralelo = paralelo.and_then(|p| p.parse().ok()).unwrap_or(PARALELO).max(1);
    let registros = proceso::datos_locales(raiz).join("tabla");
    if let Err(e) = std::fs::create_dir_all(&registros) {
        eprintln!("{}: {e}", registros.display());
        return false;
    }
    let mut omitidas = BTreeSet::new();
    let mut partes = Vec::new();
    let mut errores = Vec::new();
    let mut orden: Vec<&suites::Suite> = suites::SUITES.iter().collect();
    orden.sort_by_key(|s| !LARGAS.contains(&s.nombre));
    for s in orden {
        let dir = suites::carpeta(s);
        let mut fuera = BTreeSet::new();
        let claves = suites::claves(&tabla, s, dir.as_deref(), &mut fuera);
        let suyas = repartir(s.nombre, &claves, rapida);
        // De una suite que esta pasada no toca no se dice nada.
        if !rapida || !suyas.is_empty() || RAPIDAS.contains(&s.nombre) {
            omitidas.extend(fuera);
        }
        let Some(dir) = dir.filter(|_| !suyas.is_empty()) else { continue };
        eprintln!("compilando {}", s.nombre);
        let (ok, salida) = proceso::capturar(&mut suites::orden(raiz, s, &dir, true));
        if ok {
            partes.extend(suyas);
        } else {
            eprintln!("{}", suites::cola(&salida));
            errores.push(format!("{}: no compila", s.nombre));
        }
    }

    let ctx = Contexto { raiz, registros, hilos: if paralelo > 1 { 12 } else { 24 } };
    let siguiente = AtomicUsize::new(0);
    let hechas = Mutex::new(Vec::new());
    std::thread::scope(|sc| {
        for _ in 0..paralelo.min(partes.len()) {
            sc.spawn(|| {
                loop {
                    let i = siguiente.fetch_add(1, Ordering::Relaxed);
                    let Some(p) = partes.get(i) else { break };
                    let t = Instant::now();
                    let (ok, r) = ctx.correr(p, &format!("{i:02}-{}", p.suite));
                    eprintln!("parte {}/{} {} hecha en {:.0} s", i + 1, partes.len(), p.suite, t.elapsed().as_secs_f64());
                    // Se dice ya, sin esperar a las demas; al final se repite a solas.
                    for (k, v, m) in faltas(&tabla, p, &r) {
                        eprintln!("  por debajo, pendiente de repetir: {} {k}: {} < minimo {m}", p.suite, cifra(v));
                    }
                    if let Ok(mut h) = hechas.lock() {
                        h.push((i, ok, r));
                    }
                }
            });
        }
    });
    let mut hechas = hechas.into_inner().unwrap_or_default();
    hechas.sort_by_key(|h| h.0);

    let mut resultados = Tabla::new();
    let mut lineas = Vec::new();
    let mut medidas = 0;
    for (i, ok, mut r) in hechas {
        let p = &partes[i];
        medidas += p.claves.len();
        let mut mal = faltas(&tabla, p, &r);
        if !mal.is_empty() || !ok {
            eprintln!("repitiendo a solas la parte {} ({})", i + 1, p.suite);
            let (ok2, r2) = ctx.correr(p, &format!("{i:02}-{}-solo", p.suite));
            let mal2 = faltas(&tabla, p, &r2);
            for (k, v, m) in &mal {
                if !mal2.iter().any(|f| &f.0 == k) {
                    let luego = r2.get(&(p.suite.to_string(), k.clone())).copied();
                    lineas.push(format!("INESTABLE {} {k}: {} y a solas {} (minimo {m})", p.suite, cifra(*v), cifra(luego)));
                }
            }
            if !ok2 {
                errores.push(format!("{}: la suite falla (registro {i:02}-{}-solo.log)", p.suite, p.suite));
            }
            mal = mal2;
            r = r2;
        }
        for (k, v, m) in mal {
            lineas.push(format!("BAJA      {} {k}: {} < minimo {m}", p.suite, cifra(v)));
        }
        resultados.extend(r);
    }

    if let Some(p) = salida
        && let Err(e) = std::fs::write(p, minimos::escribir(&resultados))
    {
        eprintln!("{p}: {e}");
    }
    for l in &lineas {
        println!("{l}");
    }
    for e in &errores {
        println!("ERROR     {e}");
    }
    for (s, k) in &omitidas {
        println!("OMITIDA   {s} {k} (suite o carpeta no disponible)");
    }
    let bien = lineas.is_empty() && errores.is_empty();
    println!(
        "tabla{}: {medidas} cifras medidas en {:.0} s, {}; registros en {}",
        if rapida { " (rapida)" } else { "" },
        inicio.elapsed().as_secs_f64(),
        if bien { "ninguna por debajo".to_string() } else { format!("{} por debajo o inestables", lineas.len()) },
        ctx.registros.display()
    );
    bien
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn minimos() -> Tabla {
        let raiz = std::path::Path::new(env!("CARGO_MANIFEST_DIR")).join("../..");
        crate::minimos::leer(&std::fs::read_to_string(raiz.join(crate::minimos::ARCHIVO)).unwrap()).unwrap()
    }

    fn claves(t: &Tabla, suite: &str) -> Vec<String> {
        t.keys().filter(|(s, _)| s == suite).map(|(_, k)| k.clone()).collect()
    }

    #[test]
    fn la_pasada_completa_mide_cada_minimo_una_vez() {
        let t = minimos();
        let mut medidas = Vec::new();
        for s in suites::SUITES {
            for p in repartir(s.nombre, &claves(&t, s.nombre), false) {
                medidas.extend(p.claves.into_iter().map(|k| (p.suite.to_string(), k)));
            }
        }
        let distintas: BTreeSet<_> = medidas.iter().cloned().collect();
        assert_eq!(medidas.len(), distintas.len());
        assert_eq!(distintas, t.keys().cloned().collect());
    }

    #[test]
    fn la_rapida_es_una_parte_y_las_partes_nombran_carpetas_con_minimo() {
        let t = minimos();
        let rapidas: Vec<&str> = suites::SUITES.iter().flat_map(|s| repartir(s.nombre, &claves(&t, s.nombre), true)).map(|p| p.suite).collect();
        assert_eq!(rapidas, ["wpt-engine", "wasm-spec", "pdfjs"]);
        for (s, _, grupo) in PARTES {
            for k in *grupo {
                assert!(t.contains_key(&(s.to_string(), k.to_string())), "{s} {k}");
            }
        }
    }

    #[test]
    fn solo_es_falta_lo_que_baja_o_no_sale() {
        let t = crate::minimos::leer("s a 10\ns b 10\ns c 10\ns d 10\n").unwrap();
        let r = crate::minimos::leer("s a 9\ns b 10\ns c 11\n").unwrap();
        let p = Parte { suite: "s", claves: ["a", "b", "c", "d"].map(String::from).to_vec() };
        assert_eq!(faltas(&t, &p, &r), [("a".into(), Some(9), 10), ("d".into(), None, 10)]);
    }
}
