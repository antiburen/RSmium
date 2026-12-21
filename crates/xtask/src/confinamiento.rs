//! Confinamiento de `unsafe` (RULES, regla 3): que solo lo tengan los crates de [`CRATES_UNSAFE`] y que nada
//! compile codigo fuera de lo que `comprobar` revisa.
//!
//! Capas, de dentro afuera:
//! - el compilador: los lints del workspace dicen `unsafe_code = "forbid"` y todo crate fuera de la lista los
//!   hereda; nada puede bajarlos (`--cap-lints` o `rustflags` en `.cargo/config.toml` estan prohibidos);
//! - el texto: `unsafe`, `allow(unsafe_code)` y `proc_macro` fuera de la lista son error, y cada crate de la lista
//!   tiene ademas sus construcciones vetadas;
//! - el workspace: todo paquete que Cargo pueda compilar es un miembro que se revisa. Ni dependencias por ruta a
//!   carpetas que no son miembros (Cargo las convertiria en miembros aunque esten en `target-*` o en algo que
//!   `.gitignore` oculta), ni `[package]` en una carpeta que no es miembro, ni paquetes locales en `Cargo.lock` que
//!   no esten en el grafo, ni macros procedurales (emiten `unsafe` que el lint no ve).

use crate::archivos::Entrada;
use crate::comprobar::{Problema, error};
use crate::grafo::{self, Grafo};
use crate::rust;
use crate::toml::{self, Valor};
use std::collections::BTreeSet;
use std::path::Path;

/// Un crate que puede usar `unsafe`.
#[derive(Debug)]
pub struct CrateUnsafe {
    /// Carpeta del paquete, relativa a la raiz y sin barra final. El archivo ha de pertenecer a este paquete
    /// exactamente (no a uno anidado dentro).
    pub dir: &'static str,
    pub motivo: &'static str,
    /// Construcciones que no puede tener aunque admita `unsafe`, buscadas en el codigo sin espacios, comentarios
    /// ni contenido de cadenas. Un patron que acaba en letra exige que despues no siga un identificador.
    pub vetado: &'static [&'static str],
}

/// Crates que pueden usar `unsafe` (RULES, regla 3), uno por motivo y cada uno con una API segura pequena,
/// `// SAFETY:` en cada bloque, sus pruebas y revision de seguridad en cada cambio. Todos los demas heredan
/// `unsafe_code = "forbid"` de los lints del workspace. Anadir uno es cambiar esta lista, la regla 3 y la ficha
/// del crate, y lo decide el coordinador. Previsto: `crates/jit-mem` (memoria ejecutable del JIT, nunca escribible y
/// ejecutable a la vez).
pub const CRATES_UNSAFE: &[CrateUnsafe] = &[
    CrateUnsafe { dir: "crates/sys", motivo: "llamadas al sistema operativo", vetado: &[] },
    CrateUnsafe {
        dir: "crates/arch",
        motivo: "instrucciones de la CPU (precarga, SIMD)",
        // Ni FFI, ni simbolos exportados o colocados a mano, ni sistema operativo.
        vetado: &[
            "extern\"",
            "extern{",
            "link(",
            "link_name",
            "link_section",
            "no_mangle",
            "export_name",
            "global_asm",
            "std::fs",
            "std::process",
            "std::net",
            "std::os",
            "std::env",
            "::fs",
            "{fs",
            ",fs",
            "::process",
            "{process",
            ",process",
            "::net",
            "{net",
            ",net",
        ],
    },
];

/// Lo vetado en todos los crates de la lista: que su codigo salga de su carpeta, donde no se revisa.
const VETADO_EN_LA_LISTA: &[&str] = &["include!"];

/// Lista legible de las carpetas permitidas.
pub fn lista() -> String {
    CRATES_UNSAFE.iter().map(|c| c.dir).collect::<Vec<_>>().join(", ")
}

/// Un crate que puede tener script de compilacion (`build.rs`).
#[derive(Debug)]
pub struct ScriptPermitido {
    /// Carpeta del paquete, relativa a la raiz y sin barra final.
    pub dir: &'static str,
    pub motivo: &'static str,
    /// Las cadenas del script con directivas de Cargo (`cargo:...`) admitidas, tal cual estan escritas en el codigo
    /// (con sus escapes). Cualquier otra cadena con `cargo:` o `rustc-` es error.
    pub directivas: &'static [&'static str],
}

/// Crates con script de compilacion. Un script corre en la maquina de quien compila y sus directivas cambian el
/// enlazado y la compilacion sin pasar por los lints (`rustc-link-arg`, `rustc-flags`, `rustc-cfg`, `rustc-env`):
/// cada uno se justifica aqui, con exactamente las directivas que emite, y lo decide el coordinador.
pub const SCRIPTS_DE_COMPILACION: &[ScriptPermitido] = &[ScriptPermitido {
    dir: "crates/browser",
    motivo: "incrustar el manifiesto de Windows en el ejecutable",
    directivas: &[
        "cargo:rerun-if-changed=rsmium.manifest",
        "cargo:rustc-link-arg-bins=/MANIFEST:EMBED",
        "cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}\\\\rsmium.manifest",
    ],
}];

/// Contenido (tal cual esta escrito) y posicion de cada literal de cadena de `texto`; `codigo` es el de
/// [`rust::solo_codigo`], donde el interior de las cadenas ya son espacios.
fn cadenas<'a>(texto: &'a str, codigo: &str) -> Vec<(usize, &'a str)> {
    let b = codigo.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'"' {
            let Some(fin) = b[i + 1..].iter().position(|&c| c == b'"').map(|f| i + 1 + f) else { break };
            out.push((i, texto.get(i + 1..fin).unwrap_or("")));
            i = fin + 1;
        } else {
            i += 1;
        }
    }
    out
}

/// Reglas del script de compilacion: solo en los crates de [`SCRIPTS_DE_COMPILACION`] y solo con sus directivas.
pub fn comprobar_script(rel: &str, texto: &str, codigo: &str, paquetes: &BTreeSet<String>) -> Vec<Problema> {
    let mut out = Vec::new();
    let Some(dir) = paquete_de(rel, paquetes) else { return out };
    if rel != format!("{dir}/build.rs") {
        return out;
    }
    let Some(s) = SCRIPTS_DE_COMPILACION.iter().find(|s| s.dir == dir) else {
        out.push(error(rel, 1, "build", format!("script de compilacion en {dir}, que no esta en SCRIPTS_DE_COMPILACION")));
        return out;
    };
    for (p, c) in cadenas(texto, codigo) {
        if (c.contains("cargo:") || c.contains("rustc-")) && !s.directivas.contains(&c) {
            out.push(error(rel, rust::linea_de(codigo, p), "build", format!("directiva no admitida en {} (`{c}`): {}", s.dir, s.motivo)));
        }
    }
    // Las directivas armadas a trozos no se podrian comparar.
    for m in ["concat", "include_str", "include_bytes", "include"] {
        for p in rust::palabras(codigo, m) {
            out.push(error(rel, rust::linea_de(codigo, p), "build", format!("`{m}!` en un script de compilacion")));
        }
    }
    out
}

/// Carpetas de los paquetes (`Cargo.toml` con `[package]`) entre los archivos del repositorio.
pub fn paquetes(lista: &[Entrada]) -> BTreeSet<String> {
    lista
        .iter()
        .filter_map(|e| {
            let dir = if e.rel == "Cargo.toml" { "" } else { e.rel.strip_suffix("/Cargo.toml")? };
            let t = std::fs::read_to_string(&e.ruta).ok()?;
            toml::leer(&t).iter().any(|x| x.tabla == ["package"]).then(|| dir.to_string())
        })
        .collect()
}

/// El paquete al que pertenece `rel`: la carpeta de paquete mas profunda que lo contiene.
pub fn paquete_de<'a>(rel: &str, paquetes: &'a BTreeSet<String>) -> Option<&'a str> {
    paquetes
        .iter()
        .filter(|d| d.is_empty() || (rel.starts_with(d.as_str()) && rel.as_bytes().get(d.len()) == Some(&b'/')))
        .max_by_key(|d| d.len())
        .map(|d| d.as_str())
}

/// La entrada de la lista si `rel` pertenece exactamente a uno de sus paquetes.
pub fn crate_unsafe_de(rel: &str, paquetes: &BTreeSet<String>) -> Option<&'static CrateUnsafe> {
    let p = paquete_de(rel, paquetes)?;
    CRATES_UNSAFE.iter().find(|c| c.dir == p)
}

/// El codigo sin espacios (salvo uno entre dos identificadores, para no pegarlos), con la posicion original de
/// cada byte que queda.
fn compacto(codigo: &str) -> (String, Vec<usize>) {
    let mut s = String::with_capacity(codigo.len());
    let mut pos = Vec::with_capacity(codigo.len());
    let mut hueco = false;
    for (i, c) in codigo.char_indices() {
        if c.is_whitespace() {
            hueco = true;
            continue;
        }
        let ident = |c: char| c.is_alphanumeric() || c == '_';
        if hueco && ident(c) && s.chars().next_back().is_some_and(ident) {
            s.push(' ');
            pos.push(i);
        }
        hueco = false;
        s.push(c);
        pos.extend(std::iter::repeat_n(i, c.len_utf8()));
    }
    (s, pos)
}

fn es_ident(c: u8) -> bool {
    c.is_ascii_alphanumeric() || c == b'_'
}

/// Posiciones (en `codigo`) de `patron` en el codigo compactado. Si el patron empieza o acaba en letra, no puede
/// pegarse a un identificador por ese lado.
fn buscar_compacto(comp: &(String, Vec<usize>), patron: &str) -> Vec<usize> {
    let (s, pos) = comp;
    let b = s.as_bytes();
    let pb = patron.as_bytes();
    s.match_indices(patron)
        .map(|(i, _)| i)
        .filter(|&i| {
            let antes = pb.first().is_some_and(|&c| es_ident(c)) && i > 0 && es_ident(b[i - 1]);
            let fin = i + pb.len();
            let despues = pb.last().is_some_and(|&c| es_ident(c)) && b.get(fin).is_some_and(|&c| es_ident(c));
            !antes && !despues
        })
        .map(|i| pos[i])
        .collect()
}

/// Atributos (`#[...]` y `#![...]`, aunque ocupen varias lineas o lleven espacios): posicion y texto compactado.
fn atributos(codigo: &str) -> Vec<(usize, String)> {
    let b = codigo.as_bytes();
    let mut out = Vec::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] != b'#' {
            i += 1;
            continue;
        }
        let ini = i;
        let mut j = i + 1;
        let saltar = |j: &mut usize| {
            while *j < b.len() && b[*j].is_ascii_whitespace() {
                *j += 1;
            }
        };
        saltar(&mut j);
        if b.get(j) == Some(&b'!') {
            j += 1;
            saltar(&mut j);
        }
        if b.get(j) != Some(&b'[') {
            i += 1;
            continue;
        }
        let mut prof = 0usize;
        let mut k = j;
        while k < b.len() {
            match b[k] {
                b'[' => prof += 1,
                b']' => {
                    prof -= 1;
                    if prof == 0 {
                        break;
                    }
                }
                _ => {}
            }
            k += 1;
        }
        let fin = k.min(b.len());
        out.push((ini, compacto(&codigo[ini..fin]).0));
        i = fin.max(ini + 1);
    }
    out
}

/// Reglas de `unsafe` de un archivo `.rs`: `texto` es el original y `codigo` el de [`rust::solo_codigo`].
pub fn comprobar_rs(rel: &str, texto: &str, codigo: &str, paquetes: &BTreeSet<String>) -> Vec<Problema> {
    let mut out = Vec::new();
    let linea = |p: usize| rust::linea_de(codigo, p);
    let Some(c) = crate_unsafe_de(rel, paquetes) else {
        for p in rust::palabras(codigo, "unsafe") {
            out.push(error(rel, linea(p), "unsafe", format!("`unsafe` fuera de los crates permitidos ({}; RULES, regla 3)", lista())));
        }
        for (p, a) in atributos(codigo) {
            let baja = ["allow(", "expect(", "warn("].iter().any(|x| a.contains(x));
            if baja && rust::palabras(&a, "unsafe_code").next().is_some() {
                out.push(error(rel, linea(p), "unsafe", format!("se permite `unsafe_code` fuera de los crates permitidos ({})", lista())));
            }
        }
        // Una macro procedural emite codigo que el lint `unsafe_code` del crate que la usa no ve.
        for p in rust::palabras(codigo, "proc_macro") {
            out.push(error(rel, linea(p), "unsafe", "`proc_macro` prohibido: sus expansiones esquivan `forbid(unsafe_code)` (RULES, regla 3)".into()));
        }
        return out;
    };
    let comp = compacto(codigo);
    for v in c.vetado.iter().chain(VETADO_EN_LA_LISTA) {
        for p in buscar_compacto(&comp, v) {
            out.push(error(rel, linea(p), "unsafe", format!("`{v}` vetado en {} ({})", c.dir, c.motivo)));
        }
    }
    // `#[path]` solo a un archivo de la misma carpeta: el codigo de fuera no se revisa como de este crate.
    for (p, a) in atributos(codigo) {
        if a.starts_with("#[path=") || a.starts_with("#![path=") {
            let valor = texto.get(p..).unwrap_or("").split(']').next().unwrap_or("");
            let valor = valor.split('"').nth(1).unwrap_or("");
            if valor.is_empty() || valor.contains(['/', '\\', ':']) || valor.contains("..") {
                out.push(error(rel, linea(p), "unsafe", format!("`#[path]` fuera de la carpeta del modulo en {}", c.dir)));
            }
        }
    }
    out
}

/// Claves de un manifiesto aplanadas: tabla, clave y las de las tablas en linea.
fn claves(e: &[toml::Entrada]) -> Vec<(Vec<String>, usize)> {
    fn rec(base: Vec<String>, v: &Valor, linea: usize, out: &mut Vec<(Vec<String>, usize)>) {
        if let Valor::Tabla(t) = v {
            for (k, v) in t {
                let mut b = base.clone();
                b.extend(k.iter().cloned());
                rec(b, v, linea, out);
            }
        }
        out.push((base, linea));
    }
    let mut out = Vec::new();
    for x in e {
        let mut k = x.tabla.clone();
        k.extend(x.clave.iter().cloned());
        rec(k, &x.valor, x.linea, &mut out);
    }
    out
}

/// Reglas de `unsafe` de un manifiesto.
pub fn comprobar_manifiesto(rel: &str, e: &[toml::Entrada]) -> Vec<Problema> {
    let mut out = Vec::new();
    let dir = rel.strip_suffix("/Cargo.toml").unwrap_or("");
    let de_la_lista = CRATES_UNSAFE.iter().any(|c| c.dir == dir);
    for (k, linea) in claves(e) {
        if k.last().is_some_and(|x| x == "proc-macro" || x == "proc_macro") {
            out.push(error(rel, linea, "unsafe", "macros procedurales prohibidas: sus expansiones esquivan `forbid(unsafe_code)`".into()));
        }
        // El codigo de un crate de la lista vive en su carpeta, sin rutas a mano ni script de compilacion.
        let objetivo = k.first().is_some_and(|t| matches!(t.as_str(), "lib" | "bin" | "test" | "example" | "bench"));
        if de_la_lista && ((objetivo && k.last().is_some_and(|x| x == "path")) || k == ["package", "build"]) {
            out.push(error(rel, linea, "unsafe", format!("{dir} no puede fijar rutas de codigo ni `build`: lo de fuera de su carpeta no se revisa")));
        }
    }
    // El script de compilacion solo puede ser el `build.rs` por defecto (lo revisa `comprobar_script`); `build = false`
    // lo apaga y se admite.
    for x in e {
        let build = (x.tabla == ["package"] && x.clave == ["build"]) || (x.tabla.is_empty() && x.clave == ["package", "build"]);
        let en_linea = x.tabla.is_empty() && x.clave == ["package"] && matches!(&x.valor, Valor::Tabla(t) if t.iter().any(|(k, _)| k == &["build"]));
        if (build && x.valor != Valor::Bool(false)) || en_linea {
            out.push(error(rel, x.linea, "build", "`build =` en el manifiesto: el script solo puede ser el `build.rs` por defecto".into()));
        }
    }
    let lints_ws = e.iter().any(|x| x.tabla == ["lints"] && x.clave == ["workspace"] && x.valor == Valor::Bool(true));
    if e.iter().any(|x| x.tabla == ["package"]) && !lints_ws && !de_la_lista {
        out.push(error(rel, 1, "lints", "falta `[lints] workspace = true` (los lints del workspace prohiben `unsafe`)".into()));
    }
    let prohibe = e.iter().any(|x| x.tabla == ["workspace", "lints", "rust"] && x.clave == ["unsafe_code"] && x.valor == Valor::Cadena("forbid".into()));
    if rel == "Cargo.toml" && e.iter().any(|x| x.tabla == ["workspace"]) && !prohibe {
        out.push(error(rel, 1, "lints", "los lints del workspace han de tener `unsafe_code = \"forbid\"` (RULES, regla 3)".into()));
    }
    out
}

/// `.cargo/config.toml` (o `.cargo/config`): solo alias, y sin opciones que cambien la compilacion.
pub fn comprobar_config_cargo(rel: &str, texto: &str) -> Vec<Problema> {
    let mut out = Vec::new();
    for x in toml::leer(texto) {
        let mut k = x.tabla.clone();
        k.extend(x.clave.iter().cloned());
        if k.first().is_none_or(|t| t != "alias") || k.len() < 2 {
            out.push(error(rel, x.linea, "unsafe", format!("`{}`: en la configuracion de Cargo solo se admiten alias (podria bajar los lints)", k.join("."))));
            continue;
        }
        let v = match &x.valor {
            Valor::Cadena(s) => s.clone(),
            Valor::Arreglo(a) => a.iter().filter_map(Valor::cadena).collect::<Vec<_>>().join(" "),
            _ => String::new(),
        };
        if ["--config", "rustflags", "cap-lints", "-Z", "RUSTFLAGS", "--target-dir"].iter().any(|p| v.contains(p)) {
            out.push(error(rel, x.linea, "unsafe", format!("alias `{}` con opciones que cambian la compilacion", k[1..].join("."))));
        }
    }
    out
}

/// Ruta relativa con `/` dentro de la raiz, o `None` si sale de ella.
fn resolver(base: &str, p: &str) -> Option<String> {
    if p.starts_with('/') || p.starts_with('\\') || p.contains(':') {
        return None;
    }
    let mut out: Vec<&str> = base.split('/').filter(|s| !s.is_empty()).collect();
    for s in p.split(['/', '\\']) {
        match s {
            "" | "." => {}
            ".." => {
                out.pop()?;
            }
            s => out.push(s),
        }
    }
    Some(out.join("/"))
}

/// Paquetes locales (sin `source`) de `Cargo.lock`, con su linea.
pub fn locales_del_lock(texto: &str) -> Vec<(String, usize)> {
    let mut out = Vec::new();
    let mut actual: Option<(String, usize, bool)> = None;
    let cerrar = |a: Option<(String, usize, bool)>, out: &mut Vec<(String, usize)>| {
        if let Some((n, l, false)) = a {
            out.push((n, l));
        }
    };
    for (i, l) in texto.lines().enumerate() {
        let l = l.trim();
        if l == "[[package]]" {
            cerrar(actual.take(), &mut out);
            actual = Some((String::new(), i + 1, false));
        } else if l.starts_with('[') {
            cerrar(actual.take(), &mut out);
        } else if let Some(a) = actual.as_mut() {
            if let Some(n) = l.strip_prefix("name = ") {
                a.0 = n.trim_matches('"').to_string();
            } else if l.starts_with("source = ") {
                a.2 = true;
            }
        }
    }
    cerrar(actual, &mut out);
    out
}

/// Que todo lo que Cargo puede compilar sea un miembro del grafo que `comprobar` revisa.
pub fn comprobar_workspace(raiz: &Path, g: &Grafo, lista: &[Entrada], paquetes: &BTreeSet<String>) -> Vec<Problema> {
    let mut out = Vec::new();
    let miembros: BTreeSet<&str> = g.crates.values().map(|c| c.dir.as_str()).collect();
    let revisados: BTreeSet<&str> = lista.iter().map(|e| e.rel.as_str()).collect();
    for c in g.crates.values() {
        let m = format!("{}/Cargo.toml", c.dir);
        if !revisados.contains(m.as_str()) {
            out.push(error(&m, 1, "unsafe", format!("el miembro {} esta en una carpeta que comprobar no revisa (target-*, .gitignore)", c.nombre)));
        }
    }
    for p in paquetes {
        if !miembros.contains(p.as_str()) {
            out.push(error(&format!("{p}/Cargo.toml"), 1, "unsafe", "`[package]` en una carpeta que no es miembro del workspace".into()));
        }
    }
    let mut manifiestos = vec![(String::new(), "Cargo.toml".to_string())];
    manifiestos.extend(g.crates.values().map(|c| (c.dir.clone(), format!("{}/Cargo.toml", c.dir))));
    for (dir, rel) in manifiestos {
        let Ok(t) = std::fs::read_to_string(raiz.join(&rel)) else { continue };
        for d in grafo::dependencias(&toml::leer(&t)) {
            let Some(p) = d.campo("path").and_then(Valor::cadena) else { continue };
            match resolver(&dir, p) {
                Some(destino) if miembros.contains(destino.as_str()) => {}
                _ => out.push(error(&rel, d.linea, "unsafe", format!("`{}` apunta a `{p}`, que no es un miembro del workspace", d.alias))),
            }
        }
    }
    if let Ok(t) = std::fs::read_to_string(raiz.join("Cargo.lock")) {
        let nombres: BTreeSet<&str> = g.crates.keys().map(String::as_str).collect();
        let locales = locales_del_lock(&t);
        for (n, l) in &locales {
            if !nombres.contains(n.as_str()) {
                out.push(error("Cargo.lock", *l, "unsafe", format!("paquete local `{n}` que no esta en el grafo del workspace")));
            }
        }
        for n in nombres.iter().filter(|n| !locales.iter().any(|(m, _)| m == *n)) {
            out.push(error("Cargo.lock", 1, "unsafe", format!("falta el miembro `{n}` en Cargo.lock")));
        }
    }
    out
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn paq(dirs: &[&str]) -> BTreeSet<String> {
        dirs.iter().map(|s| s.to_string()).collect()
    }

    fn rs(rel: &str, src: &str, p: &BTreeSet<String>) -> Vec<usize> {
        let c = rust::solo_codigo(src);
        comprobar_rs(rel, src, &c, p).iter().map(|p| p.linea).collect()
    }

    #[test]
    fn el_archivo_ha_de_ser_del_paquete_exacto() {
        let p = paq(&["crates/sys", "crates/arch", "crates/arch/x", "crates/codecs"]);
        assert_eq!(crate_unsafe_de("crates/arch/src/a.rs", &p).map(|c| c.dir), Some("crates/arch"));
        assert_eq!(crate_unsafe_de("crates/sys/tests/a.rs", &p).map(|c| c.dir), Some("crates/sys"));
        // Un paquete anidado dentro de uno de la lista no hereda el permiso.
        assert!(crate_unsafe_de("crates/arch/x/src/a.rs", &p).is_none());
        assert_eq!(rs("crates/arch/x/src/a.rs", "unsafe { f() }", &p), [1]);
        // Ni carpetas que solo comparten prefijo, ni archivos sin paquete conocido.
        assert!(crate_unsafe_de("crates/archx/src/a.rs", &p).is_none());
        assert!(crate_unsafe_de("crates/sys2/src/a.rs", &paq(&["crates/sys", "crates/sys2"])).is_none());
        assert!(crate_unsafe_de("crates/arch/src/a.rs", &paq(&[])).is_none());
    }

    #[test]
    fn allow_en_varias_lineas() {
        let p = paq(&["crates/x"]);
        assert_eq!(rs("crates/x/src/a.rs", "#![allow(\n    dead_code,\n    unsafe_code,\n)]\nfn f() {}\n", &p), [1]);
        assert_eq!(rs("crates/x/src/a.rs", "# ! [ cfg_attr ( test , expect ( unsafe_code ) ) ]", &p), [1]);
        assert!(rs("crates/x/src/a.rs", "#![forbid(\n unsafe_code\n)]\n#[allow(dead_code)]\nfn unsafe_code() {}", &p).is_empty());
    }

    #[test]
    fn proc_macro_fuera_de_la_lista() {
        let p = paq(&["crates/x"]);
        assert_eq!(rs("crates/x/src/a.rs", "extern crate proc_macro;\nuse proc_macro::TokenStream;\n", &p), [1, 2]);
        assert_eq!(rs("crates/x/src/a.rs", "fn f(t: ::proc_macro::TokenStream) {}", &p), [1]);
        let e = toml::leer("[package]\nname = \"x\"\n[lib]\nproc-macro = true\n[[bin]]\nproc_macro = true\n[lints]\nworkspace = true\n");
        assert_eq!(comprobar_manifiesto("crates/x/Cargo.toml", &e).iter().map(|p| p.linea).collect::<Vec<_>>(), [4, 6]);
        let e = toml::leer("[package]\nname = \"x\"\nlib = { proc-macro = true }\n[lints]\nworkspace = true\n");
        assert_eq!(comprobar_manifiesto("crates/x/Cargo.toml", &e).len(), 1);
        // Tambien en los crates de la lista.
        let e = toml::leer("[package]\nname = \"rsm-arch\"\n[lib]\nproc-macro = true\n");
        assert_eq!(comprobar_manifiesto("crates/arch/Cargo.toml", &e).len(), 1);
    }

    #[test]
    fn vetado_en_arch() {
        let p = paq(&["crates/arch", "crates/sys"]);
        for (src, n) in [
            ("unsafe extern \"C\" { fn f(); }", 1),
            ("unsafe extern\n\"system\" { fn f(); }", 1),
            ("extern { fn f(); }", 1),
            ("#[link(name = \"k\")]\nunsafe extern \"C\" {}", 2),
            ("#[unsafe(no_mangle)] pub fn f() {}", 1),
            ("#[unsafe(export_name = \"g\")] pub fn f() {}", 1),
            ("#[unsafe(link_section = \".x\")] static S: u8 = 0;", 1),
            ("core::arch::global_asm!(\"\");", 1),
            ("use std::fs::File;", 2),
            ("use std::{fs, io};", 1),
            ("use std :: process :: Command ;", 2),
            ("let s = std::net::TcpStream::connect(a);", 2),
            ("include!(\"../../x/a.rs\");", 1),
            ("#[path = \"../../codecs/target-x/a.rs\"]\nmod a;", 1),
        ] {
            assert_eq!(rs("crates/arch/src/a.rs", src, &p).len(), n, "{src}");
        }
        // Lo que si necesita arch, y nombres que solo se parecen.
        let bien = "use core::arch::x86_64::*;\nlet fsx = 1; let processor = 2; let network = 3;\nunsafe { asm!(\"nop\") }\n// extern \"C\" en un comentario\nlet s = \"std::fs\";\n#[path = \"b_tests.rs\"]\nmod b;";
        assert!(rs("crates/arch/src/a.rs", bien, &p).is_empty(), "{:?}", rs("crates/arch/src/a.rs", bien, &p));
        // rsm-sys si declara FFI.
        assert!(rs("crates/sys/src/a.rs", "#[link(name = \"k\")]\nunsafe extern \"system\" { fn f(); }", &p).is_empty());
        // Un crate de la lista no fija rutas de codigo ni script de compilacion.
        let e = toml::leer("[package]\nname = \"rsm-arch\"\nbuild = \"b.rs\"\n[lib]\npath = \"../codecs/target-x/lib.rs\"\n");
        assert_eq!(comprobar_manifiesto("crates/arch/Cargo.toml", &e).iter().filter(|p| p.regla == "unsafe").count(), 2);
    }

    fn script(rel: &str, src: &str, p: &BTreeSet<String>) -> Vec<(&'static str, usize)> {
        let c = rust::solo_codigo(src);
        comprobar_script(rel, src, &c, p).iter().map(|p| (p.regla, p.linea)).collect()
    }

    #[test]
    fn scripts_de_compilacion() {
        let p = paq(&["crates/browser", "crates/x", "crates/sys"]);
        // El de browser tal cual esta hoy.
        let hoy = std::fs::read_to_string(crate::proceso::raiz().join("crates/browser/build.rs")).unwrap();
        assert!(script("crates/browser/build.rs", &hoy, &p).is_empty(), "{:?}", script("crates/browser/build.rs", &hoy, &p));
        // Cualquier otro crate con script, aunque no emita nada.
        assert_eq!(script("crates/x/build.rs", "fn main() {}", &p), [("build", 1)]);
        assert_eq!(script("crates/sys/build.rs", "fn main() {}", &p), [("build", 1)]);
        // Un `build.rs` que no esta en la raiz del paquete es un modulo cualquiera.
        assert!(script("crates/x/src/build.rs", "fn main() {}", &p).is_empty());
        // En browser, solo sus directivas exactas.
        for d in [
            "cargo:rustc-link-arg=/ENTRY:x",
            "cargo:rustc-link-arg-bins=/MANIFEST:EMBED /FORCE",
            "cargo:rustc-flags=-l foo",
            "cargo:rustc-cfg=feature=\\\"x\\\"",
            "cargo::rustc-env=RUSTC_BOOTSTRAP=1",
            "cargo:rustc-link-lib=evil",
            "rustc-cfg=x",
        ] {
            let src = format!("fn main() {{\n    println!(\"cargo:rerun-if-changed=rsmium.manifest\");\n    println!(\"{d}\");\n}}\n");
            assert_eq!(script("crates/browser/build.rs", &src, &p), [("build", 3)], "{d}");
        }
        let raw = "fn main() { println!(r#\"cargo:rustc-cfg=x\"#); }";
        assert_eq!(script("crates/browser/build.rs", raw, &p), [("build", 1)]);
        // Directivas armadas a trozos.
        let trozos = "fn main() { println!(concat!(\"car\", \"go:rus\", \"tc-cfg=x\")); }";
        assert_eq!(script("crates/browser/build.rs", trozos, &p), [("build", 1)]);
        // `build =` en el manifiesto, salvo `false`.
        let m = |s: &str| comprobar_manifiesto("crates/x/Cargo.toml", &toml::leer(&format!("[package]\nname = \"x\"\n{s}\n[lints]\nworkspace = true\n")));
        assert_eq!(m("build = \"otro.rs\"").iter().map(|p| (p.regla, p.linea)).collect::<Vec<_>>(), [("build", 3)]);
        assert_eq!(m("build = true").len(), 1);
        assert!(m("build = false").is_empty());
        let e = toml::leer("package = { name = \"x\", build = \"b.rs\" }\n[lints]\nworkspace = true\n");
        assert_eq!(comprobar_manifiesto("crates/x/Cargo.toml", &e).iter().filter(|p| p.regla == "build").count(), 1);
        for s in SCRIPTS_DE_COMPILACION {
            assert!(s.dir.starts_with("crates/") && !s.motivo.is_empty() && !s.directivas.is_empty());
        }
    }

    #[test]
    fn configuracion_de_cargo() {
        assert!(comprobar_config_cargo(".cargo/config.toml", "[alias]\nx = \"run --quiet --package rsm-xtask --\"\n").is_empty());
        for t in [
            "[build]\nrustflags = [\"--cap-lints\", \"allow\"]\n",
            "[target.x86_64-pc-windows-msvc]\nrustflags = [\"-A\", \"unsafe_code\"]\n",
            "[alias]\nx = \"run\"\n[env]\nRUSTFLAGS = \"--cap-lints=warn\"\n",
            "[alias]\nb = \"build --config build.rustflags=['--cap-lints=allow']\"\n",
            "[alias]\nb = [\"clippy\", \"--\", \"--cap-lints\", \"allow\"]\n",
            "build.rustflags = \"-Awarnings\"\n",
        ] {
            assert!(!comprobar_config_cargo(".cargo/config.toml", t).is_empty(), "{t}");
        }
    }

    #[test]
    fn lock_y_rutas() {
        let lock = "version = 4\n\n[[package]]\nname = \"rsm-a\"\nversion = \"0.1.0\"\n\n[[package]]\nname = \"ext\"\nsource = \"registry+x\"\n\n[[package]]\nname = \"rsm-malo\"\nversion = \"0.1.0\"\n";
        assert_eq!(locales_del_lock(lock), [("rsm-a".to_string(), 3), ("rsm-malo".to_string(), 11)]);
        assert_eq!(resolver("crates/a", "../b").as_deref(), Some("crates/b"));
        assert_eq!(resolver("crates/a", "target-x/y").as_deref(), Some("crates/a/target-x/y"));
        assert_eq!(resolver("", "../fuera"), None);
        assert_eq!(resolver("crates/a", "C:/x"), None);
    }

    fn escribir(raiz: &Path, ruta: &str, texto: &str) {
        let p = raiz.join(ruta);
        std::fs::create_dir_all(p.parent().unwrap()).unwrap();
        std::fs::write(p, texto).unwrap();
    }

    #[test]
    fn crate_escondido_en_target_o_ignorado() {
        // Un crate sin lints y con `unsafe` en `crates/codecs/target-malo`, usado por ruta desde un miembro: Cargo lo
        // compilaria como miembro, pero el recorrido no entra en `target-*`.
        let raiz = std::env::temp_dir().join(format!("rsm-xtask-confinamiento-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&raiz);
        escribir(&raiz, "Cargo.toml", "[workspace]\nmembers = [\"crates/*\"]\n[workspace.lints.rust]\nunsafe_code = \"forbid\"\n");
        escribir(&raiz, ".gitignore", "oculto/\n");
        let ws = "[lints]\nworkspace = true\n";
        escribir(&raiz, "crates/codecs/Cargo.toml", &format!("[package]\nname = \"rsm-codecs\"\n[dependencies]\nmalo = {{ path = \"target-malo\" }}\n{ws}"));
        escribir(&raiz, "crates/codecs/target-malo/Cargo.toml", "[package]\nname = \"malo\"\n");
        escribir(&raiz, "crates/codecs/target-malo/src/lib.rs", "pub fn f() { unsafe { g() } }");
        escribir(&raiz, "crates/b/Cargo.toml", &format!("[package]\nname = \"rsm-b\"\n[dependencies]\nm = {{ path = \"../../oculto/m\" }}\n{ws}"));
        escribir(&raiz, "oculto/m/Cargo.toml", "[package]\nname = \"m\"\n");
        // Paquete anidado no miembro dentro de un crate de la lista, aunque nadie lo use.
        escribir(&raiz, "crates/arch/Cargo.toml", "[package]\nname = \"rsm-arch\"\n");
        escribir(&raiz, "crates/arch/x/Cargo.toml", &format!("[package]\nname = \"x\"\n{ws}"));
        escribir(
            &raiz,
            "Cargo.lock",
            "version = 4\n[[package]]\nname = \"malo\"\nversion = \"0.1.0\"\n[[package]]\nname = \"rsm-arch\"\n[[package]]\nname = \"rsm-b\"\n[[package]]\nname = \"rsm-codecs\"\n[[package]]\nname = \"m\"\n",
        );
        let lista = crate::archivos::recorrer(&raiz);
        assert!(!lista.iter().any(|e| e.rel.contains("target-malo") || e.rel.starts_with("oculto")));
        let g = Grafo::leer(&raiz).unwrap();
        let paq = paquetes(&lista);
        let p = comprobar_workspace(&raiz, &g, &lista, &paq);
        let msj: Vec<(String, usize)> = p.iter().map(|p| (p.ruta.clone(), p.linea)).collect();
        assert!(msj.contains(&("crates/codecs/Cargo.toml".into(), 4)), "{p:#?}");
        assert!(msj.contains(&("crates/b/Cargo.toml".into(), 4)), "{p:#?}");
        assert!(msj.contains(&("crates/arch/x/Cargo.toml".into(), 1)), "{p:#?}");
        assert!(p.iter().any(|p| p.ruta == "Cargo.lock" && p.mensaje.contains("`malo`")), "{p:#?}");
        assert!(p.iter().any(|p| p.ruta == "Cargo.lock" && p.mensaje.contains("`m`")), "{p:#?}");
        // Y un miembro declarado en una carpeta que no se revisa.
        escribir(&raiz, "Cargo.toml", "[workspace]\nmembers = [\"crates/*\", \"crates/codecs/target-malo\"]\n");
        let g = Grafo::leer(&raiz).unwrap();
        let p = comprobar_workspace(&raiz, &g, &lista, &paq);
        assert!(p.iter().any(|p| p.ruta == "crates/codecs/target-malo/Cargo.toml"), "{p:#?}");
        let _ = std::fs::remove_dir_all(&raiz);
    }
}
