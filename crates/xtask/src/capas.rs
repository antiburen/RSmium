//! Capas de la arquitectura y presupuestos de lineas (`pruebas/capas.txt`).
//!
//! Cada crate tiene una capa y una lista de dependencias permitidas. Una dependencia normal solo puede
//! ir a un crate de una capa inferior que este en la lista; las de pruebas (`dev:`) solo tienen que
//! estar en la lista. Asi una dependencia nueva es un cambio visible en este archivo, que revisa el
//! coordinador, y la arquitectura no se erosiona en silencio.
//!
//! `prohibido <crate> <crates...>`: el crate no puede llegar a ninguno de esos ni directa ni
//! indirectamente por dependencias normales (fronteras de seguridad: lo que corre en el renderer
//! no enlaza el broker, ni al reves). Se comprueba sobre el cierre transitivo del grafo real.
//!
//! Presupuestos de lineas de `src/` (sin tablas generadas) por crate y por modulo de primer nivel:
//! aviso desde el 90 %, error al pasarse salvo excepcion declarada con fecha de caducidad.

use crate::grafo::Grafo;
use std::collections::{BTreeMap, BTreeSet};
use std::path::Path;

pub const ARCHIVO: &str = "pruebas/capas.txt";
/// Fraccion del presupuesto a partir de la que se avisa.
const AVISO: f64 = 0.9;

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Capa {
    pub capa: u32,
    pub permitidas: BTreeSet<String>,
    pub permitidas_dev: BTreeSet<String>,
    pub linea: usize,
}

#[derive(Debug, Clone, PartialEq)]
pub struct Excepcion {
    pub limite: usize,
    /// AAAA-MM-DD
    pub hasta: String,
    pub motivo: String,
    pub linea: usize,
}

#[derive(Debug, Clone, Default, PartialEq)]
pub struct Declaracion {
    pub crates: BTreeMap<String, Capa>,
    pub lineas_crate: usize,
    pub lineas_modulo: usize,
    /// `crate` o `crate/modulo` -> excepcion.
    pub excepciones: BTreeMap<String, Excepcion>,
    /// Crate -> (crates a los que no puede llegar, linea).
    pub prohibidas: BTreeMap<String, (BTreeSet<String>, usize)>,
}

fn fecha_valida(f: &str) -> bool {
    let p: Vec<&str> = f.split('-').collect();
    p.len() == 3 && p[0].len() == 4 && p[1].len() == 2 && p[2].len() == 2 && p.iter().all(|x| x.bytes().all(|c| c.is_ascii_digit()))
}

pub fn leer(texto: &str) -> Result<Declaracion, String> {
    let mut d = Declaracion { lineas_crate: usize::MAX, lineas_modulo: usize::MAX, ..Default::default() };
    for (i, l) in texto.lines().enumerate() {
        let n = i + 1;
        let l = l.split('#').next().unwrap_or("").trim();
        if l.is_empty() {
            continue;
        }
        let p: Vec<&str> = l.split_whitespace().collect();
        let num =
            |s: Option<&&str>| -> Result<usize, String> { s.and_then(|s| s.replace(['.', '_'], "").parse().ok()).ok_or(format!("linea {n}: numero esperado")) };
        match p[0] {
            "crate" => {
                let nombre = p.get(1).ok_or(format!("linea {n}: falta el nombre del crate"))?.to_string();
                let capa = num(p.get(2))? as u32;
                let mut c = Capa { capa, linea: n, ..Default::default() };
                for x in &p[3.min(p.len())..] {
                    match x.strip_prefix("dev:") {
                        Some(dv) => c.permitidas_dev.insert(dv.to_string()),
                        None => c.permitidas.insert(x.to_string()),
                    };
                }
                if d.crates.insert(nombre.clone(), c).is_some() {
                    return Err(format!("linea {n}: {nombre} repetido"));
                }
            }
            "lineas-crate" => d.lineas_crate = num(p.get(1))?,
            "lineas-modulo" => d.lineas_modulo = num(p.get(1))?,
            "excepcion" => {
                let que = p.get(1).ok_or(format!("linea {n}: falta el crate"))?.to_string();
                let limite = num(p.get(2))?;
                let hasta = p.get(3).filter(|f| fecha_valida(f)).ok_or(format!("linea {n}: fecha AAAA-MM-DD esperada"))?.to_string();
                let motivo = p[4.min(p.len())..].join(" ");
                if motivo.is_empty() {
                    return Err(format!("linea {n}: una excepcion lleva su motivo"));
                }
                d.excepciones.insert(que, Excepcion { limite, hasta, motivo, linea: n });
            }
            "prohibido" => {
                let que = p.get(1).ok_or(format!("linea {n}: falta el crate"))?.to_string();
                if p.len() < 3 {
                    return Err(format!("linea {n}: falta a que crates no puede llegar {que}"));
                }
                let e = d.prohibidas.entry(que).or_insert_with(|| (BTreeSet::new(), n));
                e.0.extend(p[2..].iter().map(|x| x.to_string()));
            }
            o => return Err(format!("linea {n}: orden desconocida `{o}`")),
        }
    }
    Ok(d)
}

/// Problema: (error?, linea del archivo de capas o 0, mensaje).
pub type Problema = (bool, usize, String);

/// Comprueba el grafo real contra las capas declaradas.
pub fn comprobar_capas(d: &Declaracion, g: &Grafo) -> Vec<Problema> {
    let mut out = Vec::new();
    for (nombre, c) in &g.crates {
        let Some(decl) = d.crates.get(nombre) else {
            out.push((true, 0, format!("{nombre} no tiene capa: anadelo a {ARCHIVO} con sus dependencias permitidas")));
            continue;
        };
        for dep in &c.normales {
            if !decl.permitidas.contains(dep) {
                out.push((true, decl.linea, format!("{nombre} depende de {dep}, que no esta permitido en {ARCHIVO}")));
            } else if let Some(cd) = d.crates.get(dep)
                && cd.capa >= decl.capa
            {
                out.push((true, decl.linea, format!("{nombre} (capa {}) depende de {dep} (capa {}): solo se depende de capas inferiores", decl.capa, cd.capa)));
            }
        }
        for dep in c.deps.difference(&c.normales) {
            if !decl.permitidas.contains(dep) && !decl.permitidas_dev.contains(dep) {
                out.push((true, decl.linea, format!("{nombre} usa {dep} en pruebas, que no esta permitido en {ARCHIVO} (`dev:{dep}`)")));
            }
        }
        for p in decl.permitidas.iter().chain(&decl.permitidas_dev) {
            if !d.crates.contains_key(p) {
                out.push((true, decl.linea, format!("{nombre}: {p} no es un crate declarado")));
            }
        }
        for p in decl.permitidas.difference(&c.normales) {
            out.push((false, decl.linea, format!("{nombre}: {p} esta permitido pero no se usa (quitalo si ya no hace falta)")));
        }
    }
    for (nombre, decl) in &d.crates {
        if !g.crates.contains_key(nombre) {
            out.push((true, decl.linea, format!("{nombre} esta declarado pero no existe en el workspace")));
        }
    }
    out.extend(comprobar_prohibidas(d, g));
    out
}

/// Aristas prohibidas sobre el cierre transitivo de las dependencias normales. Un crate que aun no
/// existe solo da aviso (la regla queda puesta para cuando se cree).
pub fn comprobar_prohibidas(d: &Declaracion, g: &Grafo) -> Vec<Problema> {
    let mut out = Vec::new();
    for (nombre, (prohibidos, linea)) in &d.prohibidas {
        if !g.crates.contains_key(nombre) {
            out.push((false, *linea, format!("prohibido {nombre}: el crate aun no existe")));
            continue;
        }
        // Anchura: el primer camino encontrado a cada crate, para explicarlo.
        let mut previo: BTreeMap<&str, &str> = BTreeMap::new();
        let mut cola = std::collections::VecDeque::from([nombre.as_str()]);
        while let Some(x) = cola.pop_front() {
            let Some(c) = g.crates.get(x) else { continue };
            for dep in &c.normales {
                if dep != nombre && !previo.contains_key(dep.as_str()) {
                    previo.insert(dep, x);
                    cola.push_back(dep);
                }
            }
        }
        for p in prohibidos {
            if previo.contains_key(p.as_str()) {
                let mut camino = vec![p.as_str()];
                while let Some(&a) = previo.get(camino[camino.len() - 1]) {
                    camino.push(a);
                    if a == nombre {
                        break;
                    }
                }
                camino.reverse();
                out.push((true, *linea, format!("{nombre} no puede llegar a {p} y llega: {}", camino.join(" -> "))));
            }
        }
    }
    out
}

/// Fecha de hoy (UTC) como AAAA-MM-DD, sin bibliotecas.
pub fn hoy() -> String {
    let dias = std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs() / 86400) as i64;
    fecha_de_dias(dias)
}

/// Dias desde 1970-01-01 a fecha civil (algoritmo de Howard Hinnant).
pub fn fecha_de_dias(z: i64) -> String {
    let z = z + 719468;
    let era = z.div_euclid(146097);
    let doe = z - era * 146097;
    let yoe = (doe - doe / 1460 + doe / 36524 - doe / 146096) / 365;
    let doy = doe - (365 * yoe + yoe / 4 - yoe / 100);
    let mp = (5 * doy + 2) / 153;
    let d = doy - (153 * mp + 2) / 5 + 1;
    let m = if mp < 10 { mp + 3 } else { mp - 9 };
    let y = yoe + era * 400 + i64::from(m <= 2);
    format!("{y:04}-{m:02}-{d:02}")
}

/// Lineas de `src/` por crate y por modulo de primer nivel (`crate/modulo`), sin archivos generados.
pub fn medir(raiz: &Path, g: &Grafo) -> (BTreeMap<String, usize>, BTreeMap<String, usize>) {
    let mut por_crate = BTreeMap::new();
    let mut por_modulo = BTreeMap::new();
    for c in g.crates.values() {
        let src = raiz.join(&c.dir).join("src");
        let mut pendientes = vec![src.clone()];
        let mut total = 0;
        while let Some(d) = pendientes.pop() {
            let Ok(rd) = std::fs::read_dir(&d) else { continue };
            for e in rd.flatten() {
                let p = e.path();
                if p.is_dir() {
                    pendientes.push(p);
                    continue;
                }
                if !p.extension().is_some_and(|x| x == "rs" || x == "js") {
                    continue;
                }
                let Ok(t) = std::fs::read_to_string(&p) else { continue };
                if crate::comprobar::es_generado(&t) {
                    continue;
                }
                let n = t.lines().count();
                total += n;
                let rel = p.strip_prefix(&src).map(|r| r.to_string_lossy().replace('\\', "/")).unwrap_or_default();
                let primero = rel.split('/').next().unwrap_or("");
                let modulo = primero.strip_suffix(".rs").unwrap_or(primero);
                *por_modulo.entry(format!("{}/{modulo}", c.nombre)).or_insert(0) += n;
            }
        }
        por_crate.insert(c.nombre.clone(), total);
    }
    (por_crate, por_modulo)
}

/// Compara las medidas con los presupuestos.
pub fn comprobar_lineas(d: &Declaracion, por_crate: &BTreeMap<String, usize>, por_modulo: &BTreeMap<String, usize>, hoy: &str) -> Vec<Problema> {
    let mut out = Vec::new();
    let mut usadas = BTreeSet::new();
    let mut mirar = |que: &str, n: usize, general: usize, tipo: &str| {
        let (limite, exc) = match d.excepciones.get(que) {
            Some(e) => {
                usadas.insert(que.to_string());
                if *e.hasta < *hoy {
                    out.push((true, e.linea, format!("la excepcion de {que} caduco el {} ({}): parte el {tipo} o renueva la excepcion", e.hasta, e.motivo)));
                    (general, None)
                } else {
                    (e.limite, Some(e))
                }
            }
            None => (general, None),
        };
        let linea = exc.map_or(0, |e| e.linea);
        if n > limite {
            let extra = if exc.is_some() { " (limite de su excepcion)" } else { "" };
            out.push((true, linea, format!("{tipo} {que}: {n} lineas, mas que su presupuesto de {limite}{extra}")));
        } else if n as f64 >= limite as f64 * AVISO {
            out.push((false, linea, format!("{tipo} {que}: {n} lineas, el {:.0} % de su presupuesto de {limite}", n as f64 * 100.0 / limite as f64)));
        }
    };
    for (c, &n) in por_crate {
        mirar(c, n, d.lineas_crate, "crate");
    }
    for (m, &n) in por_modulo {
        mirar(m, n, d.lineas_modulo, "modulo");
    }
    for (que, e) in &d.excepciones {
        if !usadas.contains(que) {
            out.push((false, e.linea, format!("la excepcion de {que} no corresponde a ningun crate ni modulo")));
        }
    }
    out
}

/// Los crates mas grandes y cuanto han crecido desde la medida anterior (guardada fuera del repositorio).
pub fn ranking(por_crate: &BTreeMap<String, usize>, anterior: &BTreeMap<String, usize>, cuantos: usize) -> String {
    let mut v: Vec<(&String, &usize)> = por_crate.iter().collect();
    v.sort_by(|a, b| b.1.cmp(a.1).then(a.0.cmp(b.0)));
    let total: usize = por_crate.values().sum();
    let total_antes: usize = anterior.values().sum();
    let mut s = format!("lineas de src/ (sin generadas): {total} en total");
    if !anterior.is_empty() {
        s.push_str(&format!(" ({:+} desde la medida anterior)", total as i64 - total_antes as i64));
    }
    s.push('\n');
    for (c, n) in v.into_iter().take(cuantos) {
        let delta = anterior.get(c).map(|a| format!(" ({:+})", *n as i64 - *a as i64)).unwrap_or_default();
        s.push_str(&format!("  {c:16} {n:7}{delta}\n"));
    }
    s
}

pub fn leer_medida(texto: &str) -> BTreeMap<String, usize> {
    texto.lines().filter_map(|l| l.split_once(' ')).filter_map(|(c, n)| Some((c.to_string(), n.trim().parse().ok()?))).collect()
}

pub fn escribir_medida(m: &BTreeMap<String, usize>) -> String {
    m.iter().map(|(c, n)| format!("{c} {n}\n")).collect()
}

#[cfg(test)]
mod pruebas {
    use super::*;
    use crate::grafo::Crate;

    fn grafo(v: &[(&str, &[&str], &[&str])]) -> Grafo {
        let mut g = Grafo::default();
        for (n, normales, dev) in v {
            let normales: BTreeSet<String> = normales.iter().map(|s| s.to_string()).collect();
            let mut deps = normales.clone();
            deps.extend(dev.iter().map(|s| s.to_string()));
            g.crates.insert(n.to_string(), Crate { nombre: n.to_string(), dir: format!("crates/{n}"), deps, normales, lib: true });
        }
        g
    }

    const DECL: &str =
        "# capas\ncrate a 0\ncrate b 1 a dev:c\ncrate c 2 a b\nlineas-crate 1000\nlineas-modulo 300\nexcepcion c 1500 2027-06-30 division pendiente\n";

    #[test]
    fn lee_la_declaracion() {
        let d = leer(DECL).unwrap();
        assert_eq!(d.crates["b"].capa, 1);
        assert!(d.crates["b"].permitidas.contains("a") && d.crates["b"].permitidas_dev.contains("c"));
        assert_eq!((d.lineas_crate, d.lineas_modulo), (1000, 300));
        assert_eq!(d.excepciones["c"].limite, 1500);
        assert!(leer("crate a").is_err());
        assert!(leer("excepcion a 10 mañana motivo").is_err());
        assert!(leer("excepcion a 10 2027-01-01").unwrap_err().contains("motivo"));
        assert!(leer("otra cosa").is_err());
        assert!(leer("crate a 0\ncrate a 1").unwrap_err().contains("repetido"));
    }

    #[test]
    fn grafo_conforme() {
        let d = leer(DECL).unwrap();
        let g = grafo(&[("a", &[], &[]), ("b", &["a"], &["c"]), ("c", &["a", "b"], &[])]);
        assert!(comprobar_capas(&d, &g).is_empty(), "{:?}", comprobar_capas(&d, &g));
    }

    #[test]
    fn dependencias_no_permitidas_o_hacia_arriba() {
        let d = leer(DECL).unwrap();
        // b anade c como dependencia normal: no esta permitida (solo dev) y ademas sube de capa.
        let g = grafo(&[("a", &[], &[]), ("b", &["a", "c"], &[]), ("c", &["a", "b"], &[])]);
        let p = comprobar_capas(&d, &g);
        assert!(p.iter().any(|x| x.0 && x.2.contains("b depende de c")), "{p:?}");
        // Permitida pero de la misma capa o superior.
        let d2 = leer("crate a 1\ncrate b 1 a\n").unwrap();
        let g2 = grafo(&[("a", &[], &[]), ("b", &["a"], &[])]);
        assert!(comprobar_capas(&d2, &g2)[0].2.contains("solo se depende de capas inferiores"));
        // Crate sin capa, dependencia de pruebas sin declarar y permitidas sin usar.
        let g3 = grafo(&[("a", &[], &["b"]), ("b", &["a"], &[]), ("c", &["a", "b"], &[]), ("d", &[], &[])]);
        let p3 = comprobar_capas(&d, &g3);
        assert!(p3.iter().any(|x| x.0 && x.2.contains("d no tiene capa")));
        assert!(p3.iter().any(|x| x.0 && x.2.contains("a usa b en pruebas")));
        let g4 = grafo(&[("a", &[], &[]), ("b", &[], &[]), ("c", &["a", "b"], &[])]);
        assert!(comprobar_capas(&d, &g4).iter().any(|x| !x.0 && x.2.contains("permitido pero no se usa")));
    }

    #[test]
    fn aristas_prohibidas_transitivas() {
        let d = leer("crate a 0\ncrate b 1 a\ncrate c 2 b\nprohibido c a\nprohibido z a\n").unwrap();
        assert!(d.prohibidas["c"].0.contains("a"));
        assert!(leer("prohibido c").is_err());
        // c llega a a solo a traves de b: error, con el camino.
        let g = grafo(&[("a", &[], &[]), ("b", &["a"], &[]), ("c", &["b"], &[])]);
        let p = comprobar_prohibidas(&d, &g);
        assert!(p.iter().any(|x| x.0 && x.2 == "c no puede llegar a a y llega: c -> b -> a"), "{p:?}");
        // Un crate que aun no existe solo avisa.
        assert!(p.iter().any(|x| !x.0 && x.2.contains("prohibido z")), "{p:?}");
        // Sin el camino (o solo en pruebas), nada.
        let g2 = grafo(&[("a", &[], &[]), ("b", &[], &["a"]), ("c", &["b"], &[])]);
        assert!(comprobar_prohibidas(&d, &g2).iter().all(|x| !x.0), "una dependencia de pruebas no cuenta");
        // Tambien sale en la comprobacion general.
        assert!(comprobar_capas(&d, &g).iter().any(|x| x.0 && x.2.contains("c no puede llegar a a")));
    }

    #[test]
    fn presupuestos_de_lineas() {
        let d = leer(DECL).unwrap();
        let c: BTreeMap<String, usize> = [("a".to_string(), 950), ("b".to_string(), 1001), ("c".to_string(), 1400)].into();
        let m: BTreeMap<String, usize> = [("a/x".to_string(), 100), ("b/y".to_string(), 299)].into();
        let p = comprobar_lineas(&d, &c, &m, "2026-12-17");
        let e: Vec<(bool, &str)> = p.iter().map(|x| (x.0, x.2.as_str())).collect();
        assert!(e.iter().any(|(err, t)| !err && t.starts_with("crate a: 950")), "{e:?}");
        assert!(e.iter().any(|(err, t)| *err && t.starts_with("crate b: 1001")), "{e:?}");
        assert!(e.iter().any(|(err, t)| !err && t.starts_with("crate c: 1400")), "{e:?}");
        assert!(e.iter().any(|(err, t)| !err && t.starts_with("modulo b/y")), "{e:?}");
        assert_eq!(p.iter().filter(|x| x.0).count(), 1);
        // Excepcion caducada: error y se aplica el presupuesto general.
        let p = comprobar_lineas(&d, &c, &m, "2027-07-01");
        assert!(p.iter().any(|x| x.0 && x.2.contains("caduco")));
        assert!(p.iter().any(|x| x.0 && x.2.starts_with("crate c: 1400")));
    }

    #[test]
    fn fechas() {
        assert_eq!(fecha_de_dias(0), "1970-01-01");
        assert_eq!(fecha_de_dias(20_804), "2026-12-17");
        assert_eq!(fecha_de_dias(11_016), "2000-02-29");
        assert!(hoy().len() == 10);
    }

    #[test]
    fn ranking_con_crecimiento() {
        let ahora: BTreeMap<String, usize> = [("a".to_string(), 100), ("b".to_string(), 300)].into();
        let antes: BTreeMap<String, usize> = [("a".to_string(), 90), ("b".to_string(), 300)].into();
        let s = ranking(&ahora, &antes, 5);
        assert!(s.contains("400 en total (+10"), "{s}");
        assert!(s.find("  b ").unwrap() < s.find("  a ").unwrap());
        assert!(s.contains("(+10)"));
        assert_eq!(leer_medida(&escribir_medida(&ahora)), ahora);
    }

    #[test]
    fn repositorio_conforme() {
        let raiz = crate::proceso::raiz();
        let d = leer(&std::fs::read_to_string(raiz.join(ARCHIVO)).unwrap()).unwrap();
        let g = Grafo::leer(&raiz).unwrap();
        let errores: Vec<_> = comprobar_capas(&d, &g).into_iter().filter(|p| p.0).collect();
        assert!(errores.is_empty(), "{errores:?}");
    }
}
