//! Un objeto que crea el navegador no se rellena con `[[Set]]` (`set_property`, `set_index`): un
//! accesor que la pagina ponga en `Object.prototype` recibiria lo que se escribe, tambien las
//! primitivas internas de un script. Se define (`define_property`). Las excepciones, una por uso,
//! en [`LISTA`].

use crate::comprobar::{Problema, error};
use crate::rust;

pub const LISTA: &str = "pruebas/asignaciones.txt";
const LLAMADAS: [&str; 2] = [".set_property(", ".set_index("];

/// Si `rel` es codigo del navegador: fuera quedan el motor de JavaScript, que hace `[[Set]]` cuando
/// la norma lo manda, y las pruebas.
pub fn se_revisa(rel: &str) -> bool {
    rel.starts_with("crates/") && rel.contains("/src/") && rel.ends_with(".rs") && !rel.starts_with("crates/js/") && !rel.starts_with("crates/js-")
}

/// Cada uso: numero de linea y la linea, sin sangria. No cuentan los comentarios ni las cadenas.
fn usos(texto: &str) -> Vec<(usize, &str)> {
    let codigo = rust::solo_codigo(texto);
    codigo
        .lines()
        .zip(texto.lines())
        .enumerate()
        .flat_map(|(i, (c, l))| LLAMADAS.iter().flat_map(move |p| c.match_indices(p).map(move |_| (i + 1, l.trim()))))
        .collect()
}

/// Los usos de `archivos` (ruta y texto) que no estan en la lista, y las entradas que sobran o no
/// dicen por que.
pub fn comprobar(archivos: &[(String, String)], lista: &str) -> Vec<Problema> {
    let mut out = Vec::new();
    // Ruta, codigo y si ya cubrio un uso.
    let mut permitidos = Vec::new();
    for (i, l) in lista.lines().enumerate().filter(|(_, l)| !l.trim().is_empty() && !l.starts_with('#')) {
        let mut campos = l.split(" | ").map(str::trim);
        match (campos.next(), campos.next(), campos.next()) {
            (Some(ruta), Some(codigo), Some(motivo)) if !codigo.is_empty() && !motivo.is_empty() => permitidos.push((i + 1, ruta, codigo, false)),
            _ => out.push(error(LISTA, i + 1, "asignacion", "se espera `ruta | codigo | motivo`".into())),
        }
    }
    for (rel, texto) in archivos.iter().filter(|(rel, _)| se_revisa(rel)) {
        for (n, linea) in usos(texto) {
            match permitidos.iter_mut().find(|p| !p.3 && p.1 == rel && linea.contains(p.2)) {
                Some(p) => p.3 = true,
                None => out.push(error(
                    rel,
                    n,
                    "asignacion",
                    format!("usa `define_property`: un `[[Set]]` pasa por los accesores de la pagina (excepciones en {LISTA})"),
                )),
            }
        }
    }
    out.extend(permitidos.iter().filter(|p| !p.3).map(|p| error(LISTA, p.0, "asignacion", format!("no queda tal uso en {}: quitalo de la lista", p.1))));
    out
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn en(rel: &str, texto: &str) -> Vec<(String, String)> {
        vec![(rel.to_string(), texto.to_string())]
    }

    #[test]
    fn un_set_property_nuevo_es_un_error() {
        let a = en("crates/webapi/src/x.rs", "fn f() {\n    rt.set_property(n, name, v)?;\n    rt.set_index(a, 0, v)?; rt.set_index(a, 1, v)?;\n}\n");
        assert_eq!(comprobar(&a, "").iter().map(|p| p.linea).collect::<Vec<_>>(), [2, 3, 3]);
    }

    #[test]
    fn ni_comentarios_ni_cadenas_ni_pruebas_ni_el_motor() {
        for (rel, texto) in [
            ("crates/webapi/src/x.rs", "// rt.set_property(a)\nlet s = \".set_index(\"; rt.define_property(o, k, v, true);\n"),
            ("crates/webapi/tests/x.rs", "rt.set_property(n, name, v);\n"),
            ("crates/js/src/x.rs", "rt.set_property(n, name, v);\n"),
            ("crates/js-compiler/src/x.rs", "rt.set_property(n, name, v);\n"),
        ] {
            assert_eq!(comprobar(&en(rel, texto), ""), [], "{rel}");
        }
    }

    #[test]
    fn la_lista_cubre_un_uso_por_entrada_y_solo_encoge() {
        let a = en("crates/webapi/src/x.rs", "rt.set_property(a, \"length\", n);\nrt.set_property(a, \"length\", n);\n");
        let una = "# comentario\ncrates/webapi/src/x.rs | rt.set_property(a, \"length\" | propia del array\n";
        assert_eq!(comprobar(&a, una).len(), 1);
        assert_eq!(comprobar(&a, &format!("{una}{una}")), []);
        let sobra = "crates/webapi/src/x.rs | rt.set_index(q | ya no esta\ncrates/webapi/src/x.rs | sin motivo\n";
        assert_eq!(comprobar(&en("crates/webapi/src/x.rs", ""), sobra).iter().map(|p| p.linea).collect::<Vec<_>>(), [2, 1]);
    }
}
