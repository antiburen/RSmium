//! Pruebas omitidas, para que el verde no las esconda.
//!
//! Una prueba que no puede hacer su trabajo (sin GPU, sin un vector externo...) lo dice con una
//! linea `OMITIDA <prueba>: <motivo>` escrita por `stderr` directo (`println!` y `eprintln!` los
//! retiene el arnes). `cargo x probar` las recoge de cada binario y las lista al acabar. En la CI y
//! en la pasada nocturna, una que no este en `pruebas/omitidas.txt` es un fallo; en local solo se
//! muestran.

use std::collections::BTreeSet;
use std::path::Path;
use std::sync::Mutex;

pub const ARCHIVO: &str = "pruebas/omitidas.txt";

/// (prueba, motivo) de lo ejecutado en esta orden.
static VISTAS: Mutex<BTreeSet<(String, String)>> = Mutex::new(BTreeSet::new());

/// Una linea de `pruebas/omitidas.txt`: `<prueba> | <comienzo del motivo> | <donde y por que>`.
#[derive(Debug, PartialEq, Eq)]
pub struct Esperada {
    /// Nombre de la prueba; acabado en `*`, cualquiera que empiece asi.
    prueba: String,
    motivo: String,
}

impl Esperada {
    fn cubre(&self, prueba: &str, motivo: &str) -> bool {
        let nombre = self.prueba.strip_suffix('*').map_or(prueba == self.prueba, |p| prueba.starts_with(p));
        nombre && motivo.starts_with(&self.motivo)
    }
}

/// Las omisiones que dice la salida de unas pruebas. La marca puede ir tras lo que el arnes tenga a
/// medias en la misma linea.
pub fn leer_salida(salida: &str) -> Vec<(String, String)> {
    salida.lines().filter_map(|l| l.split_once("OMITIDA ")?.1.split_once(": ")).map(|(p, m)| (p.trim().to_string(), m.trim().to_string())).collect()
}

pub fn leer_lista(texto: &str) -> Result<Vec<Esperada>, String> {
    let mut out = Vec::new();
    for (n, l) in texto.lines().enumerate() {
        let l = l.trim();
        if l.is_empty() || l.starts_with('#') {
            continue;
        }
        let campos: Vec<&str> = l.split('|').map(str::trim).collect();
        match campos[..] {
            [prueba, motivo, donde] if !prueba.is_empty() && !motivo.is_empty() && !donde.is_empty() => {
                out.push(Esperada { prueba: prueba.into(), motivo: motivo.into() });
            }
            _ => return Err(format!("{ARCHIVO}:{}: se espera `prueba | motivo | donde y por que`", n + 1)),
        }
    }
    Ok(out)
}

/// Guarda las omisiones de la salida de un binario de pruebas.
pub fn anotar(salida: &str) {
    if let Ok(mut v) = VISTAS.lock() {
        v.extend(leer_salida(salida));
    }
}

fn inesperadas<'a>(vistas: &'a BTreeSet<(String, String)>, lista: &[Esperada]) -> Vec<&'a (String, String)> {
    vistas.iter().filter(|(p, m)| !lista.iter().any(|e| e.cubre(p, m))).collect()
}

/// Lista las omisiones anotadas. Con `exigir`, falso si alguna no estaba en la lista (o la lista no
/// se puede leer).
pub fn informar(raiz: &Path, exigir: bool) -> bool {
    let vistas = VISTAS.lock().map(|v| v.clone()).unwrap_or_default();
    if vistas.is_empty() {
        return true;
    }
    let lista = std::fs::read_to_string(raiz.join(ARCHIVO)).map_err(|e| format!("{ARCHIVO}: {e}")).and_then(|t| leer_lista(&t));
    let lista = match lista {
        Ok(l) => l,
        Err(e) => {
            eprintln!("{e}");
            if exigir {
                return false;
            }
            Vec::new()
        }
    };
    eprintln!("omitidas: {}", vistas.len());
    for (p, m) in &vistas {
        eprintln!("  OMITIDA {p}: {m}");
    }
    let nuevas = inesperadas(&vistas, &lista);
    if !exigir || nuevas.is_empty() {
        return true;
    }
    eprintln!("omitidas que no estan en {ARCHIVO}: {}", nuevas.len());
    for (p, m) in nuevas {
        eprintln!("  {p}: {m}");
    }
    false
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn lee_las_omisiones_aunque_compartan_linea() {
        let s = "running 2 tests\ntest a ... OMITIDA a: sin GPU de hardware\nok\n..OMITIDA m::tests::b: falta x: y\nomitida c: no\nOMITIDA sin motivo\n";
        let par = |a: &str, b: &str| (a.to_string(), b.to_string());
        assert_eq!(leer_salida(s), [par("a", "sin GPU de hardware"), par("m::tests::b", "falta x: y")]);
    }

    #[test]
    fn solo_cubre_la_prueba_y_el_motivo_listados() {
        let lista = leer_lista("# comentario\n\n* | sin GPU | CI sin GPU\nhevc_* | sin decodificador | CI\nc | sin audio | CI\n").unwrap();
        let v: BTreeSet<(String, String)> = [
            ("a", "sin GPU de hardware"),
            ("hevc_uno", "sin decodificador HEVC"),
            ("otra", "sin decodificador HEVC"),
            ("c", "sin audio"),
            ("c2", "sin audio"),
            ("a", "falta WARP"),
        ]
        .iter()
        .map(|(p, m)| (p.to_string(), m.to_string()))
        .collect();
        let nuevas: Vec<String> = inesperadas(&v, &lista).iter().map(|(p, m)| format!("{p}: {m}")).collect();
        assert_eq!(nuevas, ["a: falta WARP", "c2: sin audio", "otra: sin decodificador HEVC"]);
    }

    /// Sin donde o por que, o sin motivo, la linea no vale: una lista asi no cubre nada en silencio.
    #[test]
    fn una_linea_incompleta_es_un_error() {
        for mala in ["a | b", "a | | c", "a | b |", " | b | c", "a | b | c | d"] {
            assert!(leer_lista(mala).is_err(), "{mala}");
        }
    }

    /// La lista del repositorio se puede leer.
    #[test]
    fn la_lista_del_repositorio_esta_bien_escrita() {
        let texto = std::fs::read_to_string(crate::proceso::raiz().join(ARCHIVO)).unwrap();
        assert!(!leer_lista(&texto).unwrap().is_empty());
    }
}
