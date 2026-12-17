//! `cargo x vigilar-alcance`: senala en un diff lo que se sale del alcance de una entrega (NORMAS, regla 10).
//!
//! - Cambios de formato en archivos de `pruebas/formato-pendiente.txt` (solo formato, bloques que solo
//!   cambian espacios o el archivo entero ya formateado), aunque vengan con cambios reales.
//! - Archivos tocados que no estan en la lista declarada por el agente.
//! - Archivos borrados, vaciados, reducidos a menos de la mitad o reescritos casi enteros.
//! - Demasiados archivos en una entrega.

use crate::diff::{Archivo, Linea, Tipo};
use std::collections::BTreeSet;

pub const MAXIMO_ARCHIVOS: usize = 60;

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Hallazgo {
    pub ruta: String,
    pub linea: usize,
    pub codigo: &'static str,
    pub mensaje: String,
}

pub struct Opciones {
    pub declarados: Option<BTreeSet<String>>,
    pub maximo: usize,
    /// Archivos de `pruebas/formato-pendiente.txt` (antes del cambio).
    pub pendientes: BTreeSet<String>,
}

pub fn normalizar(r: &str) -> String {
    r.trim().replace('\\', "/").trim_start_matches("./").to_string()
}

/// Texto sin espacios ni comas finales antes de un cierre (lo que rustfmt pone o quita).
fn sin_espacios(s: &str) -> String {
    let t: String = s.chars().filter(|c| !c.is_whitespace()).collect();
    t.replace(",)", ")").replace(",]", "]").replace(",}", "}")
}

/// Bloques de cambio de un trozo: lineas quitadas y anadidas seguidas, sin contexto entre medias.
fn bloques(lineas: &[&Linea]) -> Vec<(Vec<String>, Vec<String>, usize)> {
    let mut out = Vec::new();
    let mut actual: Option<(Vec<String>, Vec<String>, usize)> = None;
    for l in lineas {
        match l.tipo {
            Tipo::Contexto => {
                if let Some(b) = actual.take() {
                    out.push(b);
                }
            }
            Tipo::Quitada => actual.get_or_insert_with(|| (Vec::new(), Vec::new(), l.pos_nueva)).0.push(l.texto.clone()),
            Tipo::Anadida => actual.get_or_insert_with(|| (Vec::new(), Vec::new(), l.pos_nueva)).1.push(l.texto.clone()),
        }
    }
    out.extend(actual);
    out
}

/// `leer`: contenido actual de un archivo. `formateado`: si rustfmt no cambiaria ese contenido.
pub fn vigilar(archivos: &[Archivo], op: &Opciones, leer: &dyn Fn(&str) -> Option<String>, formateado: &dyn Fn(&str) -> Option<bool>) -> Vec<Hallazgo> {
    let mut out = Vec::new();
    let tocados: BTreeSet<String> = archivos.iter().map(|a| normalizar(a.ruta())).collect();
    if tocados.len() > op.maximo {
        out.push(Hallazgo {
            ruta: String::new(),
            linea: 0,
            codigo: "masivo",
            mensaje: format!("{} archivos tocados (mas de {}): cambio masivo, revisar que es lo encargado", tocados.len(), op.maximo),
        });
    }
    for a in archivos {
        let ruta = normalizar(a.ruta());
        let h = |linea: usize, codigo: &'static str, mensaje: String| Hallazgo { ruta: ruta.clone(), linea, codigo, mensaje };
        if let Some(d) = &op.declarados {
            let viejo = a.viejo.as_deref().map(normalizar);
            if !d.contains(&ruta) && viejo.as_ref().is_none_or(|v| !d.contains(v)) {
                out.push(h(0, "no-declarado", "tocado pero no esta en la lista de archivos de la entrega".into()));
            }
        }
        if ruta.starts_with("api/") && ruta.ends_with(".txt") {
            let n = a.lineas.iter().filter(|l| l.tipo != Tipo::Contexto).count();
            out.push(h(0, "api", format!("cambia la interfaz publica ({n} lineas): contrato entre crates, lo revisa el coordinador")));
        }
        if ruta == crate::capas::ARCHIVO {
            out.push(h(0, "arquitectura", "cambian las capas, dependencias permitidas o presupuestos de lineas: lo revisa el coordinador".into()));
        }
        let quitadas = a.lineas.iter().filter(|l| l.tipo == Tipo::Quitada).count();
        let anadidas = a.lineas.iter().filter(|l| l.tipo == Tipo::Anadida).count();
        if a.borrado() {
            out.push(h(0, "borrado", format!("archivo borrado ({quitadas} lineas): revisar que el borrado es lo encargado")));
            continue;
        }
        // Tamano: el nuevo se lee del disco; el viejo es el nuevo mas lo quitado menos lo anadido.
        if a.viejo.is_some() && (quitadas > 0 || anadidas > 0) {
            let nuevas = leer(&ruta).map(|t| t.lines().count()).or_else(|| {
                // Sin el archivo, solo se sabe si el diff lo cubre entero (`@@ -1,N +0,0`).
                (a.inicios.len() == 1 && anadidas == 0 && a.inicios[0] == 0).then_some(0)
            });
            if let Some(nuevas) = nuevas {
                let viejas = (nuevas + quitadas).saturating_sub(anadidas);
                if viejas > 0 && nuevas == 0 {
                    out.push(h(1, "vaciado", format!("el archivo queda vacio (tenia {viejas} lineas)")));
                } else if viejas >= 10 && nuevas * 2 < viejas {
                    out.push(h(1, "reducido", format!("de {viejas} a {nuevas} lineas (menos de la mitad)")));
                } else if viejas >= 20 && quitadas * 10 >= viejas * 9 {
                    out.push(h(1, "reescrito", format!("se quitan {quitadas} de {viejas} lineas: reescrito casi entero, revisar que no se ha perdido nada")));
                }
            }
        }
        // Formato en archivos pendientes.
        let viejo = a.viejo.as_deref().map(normalizar).unwrap_or_default();
        if !op.pendientes.contains(&ruta) && !op.pendientes.contains(&viejo) {
            continue;
        }
        let todo_quitado = sin_espacios(&a.lineas.iter().filter(|l| l.tipo == Tipo::Quitada).map(|l| l.texto.as_str()).collect::<String>());
        let todo_anadido = sin_espacios(&a.lineas.iter().filter(|l| l.tipo == Tipo::Anadida).map(|l| l.texto.as_str()).collect::<String>());
        if quitadas + anadidas > 0 && todo_quitado == todo_anadido {
            out.push(h(0, "solo-formato", "archivo de formato-pendiente con un cambio que es solo de formato (prohibido, NORMAS regla 10)".into()));
            continue;
        }
        let mut de_formato = 0;
        let mut primera = 0;
        for t in 0..a.contextos.len().max(1) {
            let lineas: Vec<&Linea> = a.lineas.iter().filter(|l| l.trozo == t).collect();
            for (q, n, pos) in bloques(&lineas) {
                let igual = sin_espacios(&q.concat()) == sin_espacios(&n.concat());
                if igual && !q.is_empty() && !n.is_empty() && q != n {
                    de_formato += 1;
                    if primera == 0 {
                        primera = pos;
                    }
                }
            }
        }
        if de_formato > 0 {
            out.push(h(
                primera,
                "formato-mezclado",
                format!("{de_formato} bloque(s) que solo cambian espacios o saltos de linea en un archivo de formato-pendiente"),
            ));
        } else if formateado(&ruta) == Some(true) {
            out.push(h(0, "formateado", "archivo de formato-pendiente que ha quedado formateado por rustfmt".into()));
        }
    }
    out.sort();
    out
}

pub fn informe(h: &[Hallazgo]) -> String {
    let mut s = String::new();
    for x in h {
        let donde = match (x.ruta.is_empty(), x.linea) {
            (true, _) => "(entrega)".to_string(),
            (false, 0) => x.ruta.clone(),
            (false, l) => format!("{}:{l}", x.ruta),
        };
        s.push_str(&format!("{donde}: [{}] {}\n", x.codigo, x.mensaje));
    }
    if h.is_empty() {
        s.push_str("vigilar-alcance: nada que senalar.\n");
    } else {
        s.push_str(&format!("\nvigilar-alcance: {} hallazgo(s). Lo que no sea parte del encargo se deshace (docs/NORMAS.md, regla 10).\n", h.len()));
    }
    s
}

#[cfg(test)]
mod pruebas {
    use super::*;
    use crate::diff;

    fn d(ruta: &str, cuerpo: &str) -> String {
        let v = cuerpo.lines().filter(|l| !l.starts_with('+')).count();
        let n = cuerpo.lines().filter(|l| !l.starts_with('-')).count();
        format!("diff --git a/{ruta} b/{ruta}\n--- a/{ruta}\n+++ b/{ruta}\n@@ -10,{v} +10,{n} @@\n{cuerpo}\n")
    }

    fn op(pendientes: &[&str]) -> Opciones {
        Opciones { declarados: None, maximo: MAXIMO_ARCHIVOS, pendientes: pendientes.iter().map(|s| s.to_string()).collect() }
    }

    fn codigos(diff_: &str, o: &Opciones) -> Vec<&'static str> {
        vigilar(&diff::leer(diff_), o, &|_| None, &|_| None).iter().map(|h| h.codigo).collect()
    }

    #[test]
    fn solo_formato_en_pendiente() {
        let x = d("crates/a/src/x.rs", " fn f() {\n-    let a = g(1,2);\n+    let a = g(1, 2);\n-    h(a)\n+    h(\n+        a,\n+    )\n }");
        assert_eq!(codigos(&x, &op(&["crates/a/src/x.rs"])), ["solo-formato"]);
        // Fuera de la lista, formatear es libre.
        assert!(codigos(&x, &op(&[])).is_empty());
    }

    #[test]
    fn formato_mezclado_con_cambios_reales() {
        let x = d("crates/a/src/x.rs", "-    let a = g(1,2);\n+    let a = g(1, 2);\n     x();\n-    h(a)\n+    h(b)");
        let h = vigilar(&diff::leer(&x), &op(&["crates/a/src/x.rs"]), &|_| None, &|_| None);
        assert_eq!(h.iter().map(|h| h.codigo).collect::<Vec<_>>(), ["formato-mezclado"]);
        assert_eq!(h[0].linea, 10);
        // Un cambio real sin formato no es hallazgo.
        let y = d("crates/a/src/x.rs", "-    h(a)\n+    h(b)");
        assert!(codigos(&y, &op(&["crates/a/src/x.rs"])).is_empty());
        // Pero si el archivo queda formateado entero, si.
        let h = vigilar(&diff::leer(&y), &op(&["crates/a/src/x.rs"]), &|_| None, &|_| Some(true));
        assert_eq!(h[0].codigo, "formateado");
    }

    #[test]
    fn archivos_no_declarados() {
        let x = format!("{}{}", d("crates/a/src/x.rs", "-a\n+b"), d("crates/b/src/y.rs", "-a\n+b"));
        let mut o = op(&[]);
        o.declarados = Some(["crates/a/src/x.rs".to_string()].into_iter().collect());
        let h = vigilar(&diff::leer(&x), &o, &|_| None, &|_| None);
        assert_eq!(h.iter().map(|h| (h.codigo, h.ruta.as_str())).collect::<Vec<_>>(), [("no-declarado", "crates/b/src/y.rs")]);
        // Rutas con barras de Windows o `./` en la lista.
        o.declarados = Some([normalizar(".\\crates\\a\\src\\x.rs"), normalizar("crates/b/src/y.rs")].into_iter().collect());
        assert!(vigilar(&diff::leer(&x), &o, &|_| None, &|_| None).is_empty());
    }

    #[test]
    fn borrados_vaciados_reducidos_y_reescritos() {
        let borrado = "diff --git a/x.rs b/x.rs\ndeleted file mode 100644\n--- a/x.rs\n+++ /dev/null\n@@ -1,2 +0,0 @@\n-a\n-b\n";
        assert_eq!(codigos(borrado, &op(&[])), ["borrado"]);
        // Vaciado: el diff quita todo y el archivo queda sin lineas.
        let cuerpo: String = (0..30).map(|i| format!("-l{i}\n")).collect();
        let vaciado = format!("diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,30 +0,0 @@\n{cuerpo}");
        assert_eq!(codigos(&vaciado, &op(&[])), ["vaciado"]);
        let h = vigilar(&diff::leer(&vaciado), &op(&[]), &|_| Some(String::new()), &|_| None);
        assert_eq!(h[0].codigo, "vaciado");
        // Reducido: 30 lineas, se quitan 20.
        let quita: String = (0..20).map(|i| format!("-l{i}\n")).collect();
        let reducido = format!("diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,20 +1,0 @@\n{quita}");
        let diez = "x\n".repeat(10);
        let h = vigilar(&diff::leer(&reducido), &op(&[]), &|_| Some(diez.clone()), &|_| None);
        assert_eq!(h[0].codigo, "reducido");
        // Reescrito: 30 lineas quitadas y otras 30 puestas.
        let pone: String = (0..30).map(|i| format!("+m{i}\n")).collect();
        let reescrito = format!("diff --git a/x.rs b/x.rs\n--- a/x.rs\n+++ b/x.rs\n@@ -1,30 +1,30 @@\n{cuerpo}{pone}");
        let treinta = "x\n".repeat(30);
        let h = vigilar(&diff::leer(&reescrito), &op(&[]), &|_| Some(treinta.clone()), &|_| None);
        assert_eq!(h[0].codigo, "reescrito");
        // Un cambio normal en un archivo grande no lo es.
        let normal = d("x.rs", "-a\n+b");
        let cien = "x\n".repeat(100);
        assert!(vigilar(&diff::leer(&normal), &op(&[]), &|_| Some(cien.clone()), &|_| None).is_empty());
    }

    #[test]
    fn contratos_y_arquitectura() {
        let x = format!("{}{}", d("api/rsm-js.txt", "-fn a()\n+fn b()"), d("pruebas/capas.txt", "-crate a 0\n+crate a 0 b"));
        assert_eq!(codigos(&x, &op(&[])), ["api", "arquitectura"]);
    }

    #[test]
    fn cambio_masivo() {
        let x: String = (0..61).map(|i| d(&format!("f{i}.rs"), "-a\n+b")).collect();
        assert_eq!(codigos(&x, &op(&[])), ["masivo"]);
        let mut o = op(&[]);
        o.maximo = 100;
        assert!(codigos(&x, &o).is_empty());
        let s = informe(&vigilar(&diff::leer(&x), &op(&[]), &|_| None, &|_| None));
        assert!(s.starts_with("(entrega): [masivo] 61 archivos"), "{s}");
    }
}
