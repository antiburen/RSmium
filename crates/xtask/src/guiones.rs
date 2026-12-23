//! Un guion interno que corre despues de la pagina no puede usar nada que ella pueda cambiar. Cada
//! uno se evalua con un nombre `rsm:`, y cada nombre tiene en [`LISTA`] la prueba de trampas que lo
//! hace correr, o por que no la necesita.

use crate::comprobar::{Problema, error};
use crate::rust;

pub const LISTA: &str = "pruebas/guiones.txt";

/// Los nombres `rsm:` que hay en cadenas de `texto` (no en comentarios), con su linea.
fn nombres(texto: &str) -> Vec<(usize, &str)> {
    let codigo = rust::solo_codigo(texto);
    let mut out = Vec::new();
    for (i, _) in texto.match_indices("\"rsm:") {
        // La comilla que abre una cadena sigue en el codigo; dentro de un comentario, no.
        if codigo.as_bytes().get(i) != Some(&b'"') {
            continue;
        }
        let resto = &texto[i + 1..];
        let largo = resto[4..].find(|c: char| !c.is_ascii_lowercase() && !c.is_ascii_digit() && c != '-').map_or(resto.len(), |n| n + 4);
        if largo > 4 && resto[largo..].starts_with('"') {
            out.push((1 + texto[..i].matches('\n').count(), &resto[..largo]));
        }
    }
    out
}

/// Las lineas donde se evalua un guion fijo (una cadena, un `include_str!` o una constante) sin
/// nombre `rsm:`. Lo que viene de una variable es de la pagina.
fn sin_nombre(texto: &str) -> Vec<usize> {
    let codigo = rust::solo_codigo(texto);
    let mut out = Vec::new();
    for (i, llamada) in codigo.match_indices(".eval(").chain(codigo.match_indices(".eval_internal(")) {
        let ini = i + llamada.len();
        let Some(arg) = texto.get(ini..).map(str::trim_start) else { continue };
        let constante = arg.split([',', ')']).next().is_some_and(|a| a.len() > 1 && a.bytes().all(|c| c.is_ascii_uppercase() || c == b'_'));
        if !(constante || arg.starts_with('"') || arg.starts_with("r\"") || arg.starts_with("r#") || arg.starts_with("include_str!")) {
            continue;
        }
        let mut abiertos = 1;
        let fin = codigo.as_bytes()[ini..].iter().position(|&c| {
            abiertos += usize::from(c == b'(');
            abiertos -= usize::from(c == b')');
            abiertos == 0
        });
        if !fin.and_then(|n| texto.get(ini..ini + n)).is_some_and(|llamada| llamada.contains("\"rsm:")) {
            out.push(1 + codigo[..i].matches('\n').count());
        }
    }
    out
}

/// Los guiones de `codigo` (ruta y texto) sin nombre o sin linea en la lista, y las entradas que
/// sobran o apuntan a una prueba que no esta en `pruebas`.
pub fn comprobar(codigo: &[(String, String)], pruebas: &[(String, String)], lista: &str) -> Vec<Problema> {
    let mut out = Vec::new();
    // Linea, nombre y si algun guion lo usa.
    let mut entradas: Vec<(usize, &str, bool)> = Vec::new();
    for (i, l) in lista.lines().enumerate().filter(|(_, l)| !l.trim().is_empty() && !l.starts_with('#')) {
        let campos: Vec<&str> = l.split(" | ").map(str::trim).collect();
        let [nombre, archivo, prueba] = campos[..] else {
            out.push(error(LISTA, i + 1, "guion", "se espera `rsm:nombre | archivo | prueba` o `rsm:nombre | - | motivo`".into()));
            continue;
        };
        entradas.push((i + 1, nombre, false));
        if archivo == "-" {
            continue;
        }
        let esta = pruebas.iter().any(|(rel, t)| rel == archivo && t.contains("traps.js") | t.contains("TRAPS") && t.contains(&format!("fn {prueba}(")));
        if !esta {
            out.push(error(LISTA, i + 1, "guion", format!("no hay una prueba de trampas `{prueba}` en {archivo}")));
        }
    }
    for (rel, texto) in codigo {
        out.extend(sin_nombre(texto).into_iter().map(|n| error(rel, n, "guion", "un guion interno se evalua con un nombre `rsm:`".into())));
        for (n, nombre) in nombres(texto) {
            match entradas.iter_mut().find(|e| e.1 == nombre) {
                Some(e) => e.2 = true,
                None => out.push(error(rel, n, "guion", format!("`{nombre}` no tiene prueba de trampas: anadela y apuntala en {LISTA}"))),
            }
        }
    }
    out.extend(entradas.iter().filter(|e| !e.2).map(|e| error(LISTA, e.0, "guion", format!("no queda ningun guion `{}`: quitalo de la lista", e.1))));
    out
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn en(rel: &str, texto: &str) -> Vec<(String, String)> {
        vec![(rel.to_string(), texto.to_string())]
    }

    fn lineas(p: Vec<Problema>) -> Vec<usize> {
        p.iter().map(|p| p.linea).collect()
    }

    #[test]
    fn un_guion_nuevo_pide_nombre_y_linea_en_la_lista() {
        let a = en(
            "crates/webapi/src/x.rs",
            "fn f() {\n    rt.eval(SOURCE, \"rsm:nuevo\")?;\n    rt.eval(\n        \"f(1)\",\n        \"suelto\",\n    )?;\n    rt.eval(&page, url)?;\n}\n",
        );
        assert_eq!(lineas(comprobar(&a, &[], "")), [3, 2]);
    }

    #[test]
    fn la_prueba_apuntada_tiene_que_existir_y_la_lista_solo_nombra_lo_que_hay() {
        let a = en("crates/webapi/src/x.rs", "// \"rsm:comentado\"\nfn f() { rt.eval(include_str!(\"a.js\"), \"rsm:a\")?; }\n");
        let t = en("crates/engine/tests/internal.rs", "use TRAPS;\n#[test]\nfn atrapa() {}\n");
        let lista = "# c\nrsm:a | crates/engine/tests/internal.rs | atrapa\n";
        assert!(comprobar(&a, &t, lista).is_empty());
        assert_eq!(lineas(comprobar(&a, &[], lista)), [2]);
        assert_eq!(lineas(comprobar(&a, &t, "rsm:a | - | al instalar\nrsm:viejo | - | ya no esta\nrsm:b | mal\n")), [3, 2]);
    }
}
