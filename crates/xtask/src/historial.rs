//! Historial de ejecuciones de pruebas: JSON por lineas en la carpeta de datos locales (fuera del
//! repositorio). Una linea por objetivo de pruebas y ejecucion: duracion, resultado, fallos e inestables.

use crate::json::{self, Json};
use std::collections::BTreeMap;
use std::path::{Path, PathBuf};

/// Lineas que se conservan al recortar el archivo.
const CONSERVAR: usize = 20_000;

#[derive(Debug, Clone, PartialEq)]
pub struct Registro {
    /// Segundos desde 1970.
    pub t: u64,
    /// `paquete objetivo` (p. ej. `rsm-js --test hostile`).
    pub clave: String,
    pub segundos: f64,
    pub pruebas: u32,
    /// `bien`, `falla` o `inestable`.
    pub resultado: String,
    pub fallos: Vec<String>,
}

impl Registro {
    pub fn a_json(&self) -> String {
        let fallos: Vec<String> = self.fallos.iter().map(|f| json::cadena(f)).collect();
        format!(
            "{{\"t\":{},\"clave\":{},\"segundos\":{:.3},\"pruebas\":{},\"resultado\":{},\"fallos\":[{}]}}",
            self.t,
            json::cadena(&self.clave),
            self.segundos,
            self.pruebas,
            json::cadena(&self.resultado),
            fallos.join(",")
        )
    }

    pub fn de_json(l: &str) -> Option<Registro> {
        let j = json::leer(l)?;
        Some(Registro {
            t: j.get("t")?.num()? as u64,
            clave: j.get("clave")?.cad()?.to_string(),
            segundos: j.get("segundos")?.num()?,
            pruebas: j.get("pruebas").and_then(Json::num).unwrap_or(0.0) as u32,
            resultado: j.get("resultado")?.cad()?.to_string(),
            fallos: j.get("fallos").map(|f| f.arr().iter().filter_map(|x| x.cad().map(str::to_string)).collect()).unwrap_or_default(),
        })
    }
}

pub fn archivo(raiz: &Path) -> PathBuf {
    crate::proceso::datos_locales(raiz).join("historial.jsonl")
}

pub fn ahora() -> u64 {
    std::time::SystemTime::now().duration_since(std::time::UNIX_EPOCH).map_or(0, |d| d.as_secs())
}

/// Lee el historial; las lineas rotas se saltan.
pub fn leer(raiz: &Path) -> Vec<Registro> {
    std::fs::read_to_string(archivo(raiz)).map(|t| t.lines().filter_map(Registro::de_json).collect()).unwrap_or_default()
}

/// Anade registros y recorta el archivo si crece demasiado.
pub fn anadir(raiz: &Path, regs: &[Registro]) {
    use std::io::Write;
    let p = archivo(raiz);
    let _ = std::fs::create_dir_all(p.parent().unwrap_or(Path::new(".")));
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(&p) {
        for r in regs {
            let _ = writeln!(f, "{}", r.a_json());
        }
    }
    if let Ok(t) = std::fs::read_to_string(&p) {
        let n = t.lines().count();
        if n > CONSERVAR * 2 {
            let resto: Vec<&str> = t.lines().skip(n - CONSERVAR).collect();
            let _ = std::fs::write(&p, resto.join("\n") + "\n");
        }
    }
}

/// Lineas que se guardan de cada intento fallido (las ultimas: alli estan el panico y el resumen).
pub const LINEAS_FALLO: usize = 200;
/// Archivos de fallos que se conservan; al pasarse se borran los mas antiguos.
pub const ARCHIVOS_FALLO: usize = 100;

/// Carpeta, junto al historial, con la salida de los intentos que fallaron.
pub fn carpeta_fallos(raiz: &Path) -> PathBuf {
    crate::proceso::datos_locales(raiz).join("fallos")
}

/// Guarda la salida de los intentos fallidos de `clave` (`(etiqueta, salida)`; de cada una, las
/// ultimas [`LINEAS_FALLO`] lineas) en un archivo nuevo de [`carpeta_fallos`] y devuelve su ruta.
pub fn guardar_fallo(raiz: &Path, clave: &str, intentos: &[(String, String)]) -> Option<PathBuf> {
    guardar_fallo_en(&carpeta_fallos(raiz), ahora(), clave, intentos, ARCHIVOS_FALLO)
}

fn guardar_fallo_en(dir: &Path, t: u64, clave: &str, intentos: &[(String, String)], maximo: usize) -> Option<PathBuf> {
    std::fs::create_dir_all(dir).ok()?;
    let nombre: String = clave.chars().map(|c| if c.is_ascii_alphanumeric() || c == '-' || c == '_' { c } else { '_' }).take(80).collect();
    // Marca de tiempo con ancho fijo: el orden alfabetico es el cronologico (para la rotacion).
    let p = (0..1000).map(|i| dir.join(format!("{t:012}-{i:03}-{nombre}.txt"))).find(|p| !p.exists())?;
    let mut texto = format!("{clave}\n");
    for (etiqueta, salida) in intentos {
        let lineas: Vec<&str> = salida.lines().collect();
        let desde = lineas.len().saturating_sub(LINEAS_FALLO);
        texto.push_str(&format!("\n===== {etiqueta} (ultimas {} de {} lineas)\n", lineas.len() - desde, lineas.len()));
        texto.push_str(&lineas[desde..].join("\n"));
        texto.push('\n');
    }
    std::fs::write(&p, texto).ok()?;
    let mut todos: Vec<PathBuf> = std::fs::read_dir(dir).ok()?.flatten().map(|e| e.path()).filter(|p| p.extension().is_some_and(|e| e == "txt")).collect();
    todos.sort();
    let sobran = todos.len().saturating_sub(maximo);
    for viejo in &todos[..sobran] {
        let _ = std::fs::remove_file(viejo);
    }
    Some(p)
}

/// Lo que se sabe de un objetivo por su historial.
#[derive(Debug, Clone, Default, PartialEq)]
pub struct Resumen {
    /// Mediana de las ultimas 5 duraciones.
    pub duracion: f64,
    /// Fallos (o inestables) en las ultimas 10 ejecuciones.
    pub fallos_recientes: u32,
    pub inestables: u32,
    pub ejecuciones: u32,
}

fn mediana(v: &mut [f64]) -> f64 {
    if v.is_empty() {
        return 0.0;
    }
    v.sort_by(|a, b| a.total_cmp(b));
    v[v.len() / 2]
}

pub fn resumir(regs: &[Registro]) -> BTreeMap<String, Resumen> {
    let mut por: BTreeMap<String, Vec<&Registro>> = BTreeMap::new();
    for r in regs {
        por.entry(r.clave.clone()).or_default().push(r);
    }
    por.into_iter()
        .map(|(k, v)| {
            let ult: Vec<&&Registro> = v.iter().rev().take(10).collect();
            let mut d: Vec<f64> = v.iter().rev().take(5).map(|r| r.segundos).collect();
            let res = Resumen {
                duracion: mediana(&mut d),
                fallos_recientes: ult.iter().filter(|r| r.resultado != "bien").count() as u32,
                inestables: ult.iter().filter(|r| r.resultado == "inestable").count() as u32,
                ejecuciones: v.len() as u32,
            };
            (k, res)
        })
        .collect()
}

/// `cargo x historial`: tendencias.
pub fn informe(regs: &[Registro]) -> String {
    if regs.is_empty() {
        return "historial vacio: se llena con `cargo x probar completo|afectado`.\n".into();
    }
    let mut s = String::new();
    let res = resumir(regs);
    s.push_str(&format!(
        "{} registros de {} objetivos\n\nMas lentos (mediana de las 5 ultimas; tendencia frente a las 5 anteriores):\n",
        regs.len(),
        res.len()
    ));
    let mut lentos: Vec<(&String, &Resumen)> = res.iter().collect();
    lentos.sort_by(|a, b| b.1.duracion.total_cmp(&a.1.duracion));
    for (k, r) in lentos.iter().take(12) {
        let mut ant: Vec<f64> = regs.iter().rev().filter(|x| &x.clave == *k).skip(5).take(5).map(|x| x.segundos).collect();
        let antes = mediana(&mut ant);
        let t = if antes > 0.0 { format!("{:+.0} %", (r.duracion - antes) * 100.0 / antes) } else { "-".into() };
        s.push_str(&format!("  {:7.1} s  {t:>7}  {k}\n", r.duracion));
    }
    let mut malos: Vec<(&String, &Resumen)> = res.iter().filter(|(_, r)| r.fallos_recientes > 0).collect();
    malos.sort_by_key(|x| std::cmp::Reverse(x.1.fallos_recientes));
    s.push_str("\nCon fallos en sus 10 ultimas ejecuciones (los inestables tambien son fallos):\n");
    if malos.is_empty() {
        s.push_str("  ninguno\n");
    }
    for (k, r) in malos {
        s.push_str(&format!("  {k}: {} fallo(s), {} inestable(s)\n", r.fallos_recientes - r.inestables, r.inestables));
        let nombres: BTreeMap<&str, usize> =
            regs.iter().rev().filter(|x| &x.clave == k).take(10).flat_map(|x| x.fallos.iter()).fold(BTreeMap::new(), |mut m, f| {
                *m.entry(f.as_str()).or_insert(0) += 1;
                m
            });
        for (n, c) in nombres {
            s.push_str(&format!("      {n} ({c})\n"));
        }
    }
    s
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn r(t: u64, clave: &str, seg: f64, res: &str, fallos: &[&str]) -> Registro {
        Registro { t, clave: clave.into(), segundos: seg, pruebas: 3, resultado: res.into(), fallos: fallos.iter().map(|s| s.to_string()).collect() }
    }

    #[test]
    fn fallos_guardados_recortados_y_rotados() {
        let dir = std::env::temp_dir().join(format!("rsm-fallos-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let larga: String = (0..300).map(|i| format!("linea {i}\n")).collect();
        let intentos = vec![("en paralelo".to_string(), larga), ("a solas 1".to_string(), "panicked at x.rs:1:1\n".to_string())];
        let p = guardar_fallo_en(&dir, 7, "rsmium --test media a::b", &intentos, 3).unwrap();
        let t = std::fs::read_to_string(&p).unwrap();
        assert!(p.file_name().unwrap().to_string_lossy().contains("rsmium_--test_media_a__b"), "{p:?}");
        assert!(t.starts_with("rsmium --test media a::b\n") && t.contains("===== en paralelo (ultimas 200 de 300 lineas)"), "{t}");
        assert!(!t.contains("linea 99\n") && t.contains("linea 100\n") && t.contains("linea 299\n"), "{t}");
        assert!(t.contains("===== a solas 1 (ultimas 1 de 1 lineas)\npanicked at x.rs:1:1"), "{t}");
        // Dos en el mismo segundo no se pisan, y solo quedan los `maximo` mas nuevos.
        let q = guardar_fallo_en(&dir, 7, "rsmium --test media a::b", &intentos, 3).unwrap();
        assert_ne!(p, q);
        for t in 8..11 {
            guardar_fallo_en(&dir, t, "otro", &intentos, 3).unwrap();
        }
        let mut quedan: Vec<String> = std::fs::read_dir(&dir).unwrap().flatten().map(|e| e.file_name().to_string_lossy().into_owned()).collect();
        quedan.sort();
        assert_eq!(quedan.len(), 3, "{quedan:?}");
        assert!(quedan.iter().all(|n| !n.starts_with("000000000007")), "{quedan:?}");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn ida_y_vuelta() {
        let x = r(5, "rsm-js --test hostile", 32.5, "inestable", &["a::b", "c \"d\""]);
        assert_eq!(Registro::de_json(&x.a_json()), Some(x));
        assert!(Registro::de_json("{roto").is_none());
    }

    #[test]
    fn resumen_y_tendencias() {
        let mut v = Vec::new();
        for i in 0..10 {
            v.push(r(i, "a", 10.0 + i as f64, "bien", &[]));
            v.push(r(i, "b", 1.0, if i == 9 { "inestable" } else { "bien" }, if i == 9 { &["b::x"] } else { &[] }));
        }
        let res = resumir(&v);
        assert_eq!(res["a"].duracion, 17.0);
        assert_eq!((res["b"].fallos_recientes, res["b"].inestables, res["b"].ejecuciones), (1, 1, 10));
        let s = informe(&v);
        assert!(s.contains("20 registros de 2 objetivos"), "{s}");
        assert!(s.contains("b: 0 fallo(s), 1 inestable(s)") && s.contains("b::x (1)"), "{s}");
        assert!(s.find("  a\n").unwrap() < s.find("  b\n").unwrap(), "{s}");
        assert!(informe(&[]).contains("vacio"));
    }
}
