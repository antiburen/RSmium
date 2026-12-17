//! Minimos de las suites externas (`pruebas/minimos.txt`) y su comparacion con una ejecucion.
//!
//! Formato: una linea por minimo, `suite clave valor`, separados por espacios; `#` empieza un
//! comentario. El mismo formato sirve para los resultados de una ejecucion (`cargo x suites`).

use std::collections::BTreeMap;

pub const ARCHIVO: &str = "pruebas/minimos.txt";

pub type Tabla = BTreeMap<(String, String), u64>;

/// Lee una linea: `None` si esta vacia o es un comentario.
pub fn linea(t: &str) -> Result<Option<(String, String, u64)>, String> {
    let t = t.split('#').next().unwrap_or("").trim();
    if t.is_empty() {
        return Ok(None);
    }
    let p: Vec<&str> = t.split_whitespace().collect();
    let [s, k, v] = p.as_slice() else { return Err(format!("se esperaban tres campos (suite clave valor): `{t}`")) };
    let v: u64 = v.replace(['.', '_'], "").parse().map_err(|_| format!("valor no numerico: `{t}`"))?;
    Ok(Some((s.to_string(), k.to_string(), v)))
}

pub fn leer(texto: &str) -> Result<Tabla, String> {
    let mut out = Tabla::new();
    for (i, l) in texto.lines().enumerate() {
        if let Some((s, k, v)) = linea(l).map_err(|e| format!("linea {}: {e}", i + 1))?
            && out.insert((s.clone(), k.clone()), v).is_some()
        {
            return Err(format!("linea {}: `{s} {k}` repetido", i + 1));
        }
    }
    Ok(out)
}

pub fn escribir(t: &Tabla) -> String {
    t.iter().map(|((s, k), v)| format!("{s} {k} {v}\n")).collect()
}

#[derive(Debug, Default)]
pub struct Comparacion {
    /// (suite, clave, minimo, obtenido)
    pub bajan: Vec<(String, String, u64, u64)>,
    pub suben: Vec<(String, String, u64, u64)>,
    /// Minimos sin resultado en la ejecucion.
    pub sin_resultado: Vec<(String, String, u64)>,
    /// Resultados sin minimo (se pueden anadir).
    pub sin_minimo: Vec<(String, String, u64)>,
}

impl Comparacion {
    /// Falla si algo baja o si falta un resultado (las cifras de suites no disponibles se quitan antes).
    pub fn falla(&self) -> bool {
        !self.bajan.is_empty() || !self.sin_resultado.is_empty()
    }

    pub fn informe(&self) -> String {
        let mut s = String::new();
        for (su, k, m, v) in &self.bajan {
            s.push_str(&format!("BAJA      {su} {k}: {v} < minimo {m}\n"));
        }
        for (su, k, m) in &self.sin_resultado {
            s.push_str(&format!("SIN DATO  {su} {k}: minimo {m} (la suite se ejecuto pero no dio esta cifra)\n"));
        }
        for (su, k, m, v) in &self.suben {
            s.push_str(&format!("SUBE      {su} {k}: {v} > minimo {m}; conviene subir el minimo en {ARCHIVO}: `{su} {k} {v}`\n"));
        }
        for (su, k, v) in &self.sin_minimo {
            s.push_str(&format!("NUEVO     {su} {k}: {v} sin minimo; se puede anadir `{su} {k} {v}` a {ARCHIVO}\n"));
        }
        s
    }
}

pub fn comparar(minimos: &Tabla, resultados: &Tabla) -> Comparacion {
    let mut c = Comparacion::default();
    for ((s, k), &m) in minimos {
        match resultados.get(&(s.clone(), k.clone())) {
            None => c.sin_resultado.push((s.clone(), k.clone(), m)),
            Some(&v) if v < m => c.bajan.push((s.clone(), k.clone(), m, v)),
            Some(&v) if v > m => c.suben.push((s.clone(), k.clone(), m, v)),
            Some(_) => {}
        }
    }
    for ((s, k), &v) in resultados {
        if !minimos.contains_key(&(s.clone(), k.clone())) {
            c.sin_minimo.push((s.clone(), k.clone(), v));
        }
    }
    c
}

#[cfg(test)]
mod pruebas {
    use super::*;

    #[test]
    fn lee_el_formato() {
        let t = leer("# comentario\n\ntest262 aplicables 40193  # cifra\nwpt-webapi IndexedDB 1_328\n").unwrap();
        assert_eq!(t[&("test262".into(), "aplicables".into())], 40193);
        assert_eq!(t[&("wpt-webapi".into(), "IndexedDB".into())], 1328);
        assert!(leer("a b").is_err());
        assert!(leer("a b c").is_err());
        assert!(leer("a b 1\na b 2").unwrap_err().contains("repetido"));
        assert_eq!(leer(&escribir(&t)).unwrap(), t);
    }

    #[test]
    fn compara_y_sugiere() {
        let m = leer("t a 100\nt b 50\nw x 10\n").unwrap();
        let r = leer("t a 99\nt b 60\nt c 5\n").unwrap();
        let c = comparar(&m, &r);
        assert_eq!(c.bajan, [("t".into(), "a".into(), 100, 99)]);
        assert_eq!(c.suben, [("t".into(), "b".into(), 50, 60)]);
        assert_eq!(c.sin_resultado, [("w".into(), "x".into(), 10)]);
        assert_eq!(c.sin_minimo, [("t".into(), "c".into(), 5)]);
        assert!(c.falla());
        let inf = c.informe();
        assert!(inf.contains("BAJA      t a: 99 < minimo 100"));
        assert!(inf.contains("conviene subir el minimo"));
        assert!(inf.contains("SIN DATO  w x"));
        // Igual o mejor en todo: no falla.
        let r2 = leer("t a 100\nt b 50\nw x 11\n").unwrap();
        assert!(!comparar(&m, &r2).falla());
        // Falta una cifra: falla.
        let r3 = leer("t a 100\nt b 50\n").unwrap();
        assert!(comparar(&m, &r3).falla());
    }
}
