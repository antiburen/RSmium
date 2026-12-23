//! Confinamiento de `unsafe` (RULES, regla 3): que solo lo tengan los crates de [`CRATES_UNSAFE`], que nada
//! compile ni enlace codigo fuera de lo que `comprobar` revisa y que nada baje los lints.
//!
//! Capas, de dentro afuera:
//! - el compilador: los lints del workspace dicen `unsafe_code = "forbid"` y todo crate fuera de la lista los
//!   hereda; ademas, la raiz de cada objetivo (biblioteca, binarios, pruebas, ejemplos, bancos, script) lleva
//!   `#![forbid(unsafe_code)]` y cada `lib.rs` `#![doc(test(attr(forbid(unsafe_code))))]`, por si un manifiesto se
//!   leyera mal. Todos en la edicion 2024 (en ella `#[no_mangle]`, `#[link_section]` y los bloques `extern` exigen
//!   `unsafe`). Nada puede bajar los lints: `.cargo/config.toml` solo tiene el alias `x` y los flujos de CI no
//!   usan `--cap-lints` ni `-A`;
//! - el texto: `unsafe`, `allow(unsafe_code)`, `proc_macro` y `unsafe` en los ejemplos de la documentacion fuera de
//!   la lista; `#[link]`, `link_name`, `link_ordinal` y bloques `extern` fuera de `rsm-sys`; y lo vetado de cada crate
//!   de la lista;
//! - el disco: lo que Cargo compila o enlaza esta todo a la vista. Ningun binario enlazable versionado, ningun `.rs`
//!   escondido por `.gitignore` ni enlace simbolico en `crates/`, scripts de compilacion solo los de
//!   [`SCRIPTS_DE_COMPILACION`] (buscados en disco como hace Cargo, y comparados enteros con su copia de aqui);
//! - el workspace: todo paquete que Cargo pueda compilar es un miembro revisado. Ni dependencias por ruta a carpetas
//!   que no son miembros, ni `[package]` fuera de los miembros, ni paquetes locales en `Cargo.lock` que no esten en el
//!   grafo, ni macros procedurales (emiten `unsafe` que el lint no ve).

use crate::archivos::Entrada;
use crate::comprobar::{Problema, aviso, error};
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
    /// Si ha de ser `#![no_std]` del todo: sin ningun `extern crate`.
    pub no_std: bool,
    /// Si puede usar FFI (`#[link]`, bloques `extern`): solo el crate del sistema operativo.
    pub ffi: bool,
    /// Si puede usar `#[path]` (solo a un archivo de la misma carpeta).
    pub path: bool,
}

/// Crates que pueden usar `unsafe` (RULES, regla 3), uno por motivo y cada uno con una API segura pequena,
/// `// SAFETY:` en cada bloque, sus pruebas y revision de seguridad en cada cambio. Todos los demas heredan
/// `unsafe_code = "forbid"` de los lints del workspace. Anadir uno es cambiar esta lista, la regla 3 y la ficha
/// del crate, y lo decide el coordinador. Previsto: `crates/jit-mem` (memoria ejecutable del JIT, nunca escribible y
/// ejecutable a la vez).
pub const CRATES_UNSAFE: &[CrateUnsafe] = &[
    CrateUnsafe { dir: "crates/sys", motivo: "llamadas al sistema operativo", vetado: &[], no_std: false, ffi: true, path: true },
    CrateUnsafe {
        dir: "crates/arch",
        motivo: "instrucciones de la CPU (precarga, SIMD)",
        // Ni simbolos exportados o colocados a mano, ni sistema operativo, ni codigo de fuera de su carpeta.
        vetado: &[
            "link_section",
            "no_mangle",
            "export_name",
            "global_asm",
            "include_str",
            "include_bytes",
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
        // Ni siquiera para detectar la CPU: lo hace con `__cpuid` y `_xgetbv` de `core::arch`.
        no_std: true,
        ffi: false,
        path: false,
    },
];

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
    /// El script entero: el del repositorio ha de ser exactamente este (sin contar los finales de linea). Cambiarlo
    /// es cambiar esta copia, y lo revisa el coordinador.
    pub texto: &'static str,
}

/// Crates con script de compilacion. Un script corre en la maquina de quien compila y sus directivas cambian el
/// enlazado y la compilacion sin pasar por los lints (`rustc-link-arg`, `rustc-flags`, `rustc-cfg`, `rustc-env`):
/// cada uno se justifica aqui, con su texto exacto.
pub const SCRIPTS_DE_COMPILACION: &[ScriptPermitido] = &[ScriptPermitido {
    dir: "crates/browser",
    motivo: "incrustar el manifiesto de Windows en el ejecutable",
    texto: r#"//! Incrusta el manifiesto de Windows en el ejecutable.
#![forbid(unsafe_code)]

fn main() {
    println!("cargo:rerun-if-changed=rsmium.manifest");
    let var = |n: &str| std::env::var(n).unwrap_or_default();
    if var("CARGO_CFG_TARGET_OS") == "windows" && var("CARGO_CFG_TARGET_ENV") == "msvc" {
        println!("cargo:rustc-link-arg-bins=/MANIFEST:EMBED");
        println!("cargo:rustc-link-arg-bins=/MANIFESTINPUT:{}\\rsmium.manifest", var("CARGO_MANIFEST_DIR"));
    }
}
"#,
}];

/// Binarios que se pueden enlazar o ejecutar. Ninguno se versiona: un `.lib` con un inicializador en `.CRT$XCU` corre
/// codigo nativo al arrancar sin una sola linea de `unsafe`.
const EXTENSIONES_BINARIAS: &[&str] = &["lib", "a", "o", "obj", "dll", "so", "dylib", "res", "exe", "rlib", "rmeta", "sys", "drv", "ocx", "cpl", "scr", "efi"];

/// Binarios enlazables versionados admitidos, con su motivo. Hoy ninguno.
const BINARIOS_PERMITIDOS: &[(&str, &str)] = &[];

/// Codigo comun de pruebas que un crate fuera de la lista toma de otro paquete con `#[path]`: (carpeta de quien lo
/// incluye, prefijo del destino, motivo). Fuera de estos, `#[path]` e `include!`/`include_str!`/`include_bytes!` solo
/// pueden apuntar dentro del propio paquete (un archivo de `perfil/` o de una carpeta ignorada no se revisa).
const RUTAS_ENTRE_PAQUETES: &[(&str, &str, &str)] = &[
    ("crates/engine/tests/", "crates/webapi/tests/cts_comun/", "pruebas de conformidad de WebGL comunes con rsm-webapi"),
    ("crates/webapi/tests/", "crates/wasm/examples/wast/", "lector de `.wast` comun con rsm-wasm"),
    ("crates/browser/tests/", "crates/engine/tests/wptserve/", "servidor y lista de pruebas de WPT comunes con rsm-engine"),
];

/// Archivos de herramientas que fijan el compilador (`rust-toolchain`): hoy ninguno es legitimo, y uno con `path`
/// cambiaria `rustc` por cualquier ejecutable.
const ARCHIVOS_DE_TOOLCHAIN: &[&str] = &["rust-toolchain", "rust-toolchain.toml"];

/// Variables que cambian el compilador o lo envuelven: en CI no se tocan.
const VARIABLES_DE_COMPILADOR: &[&str] = &[
    "RUSTC",
    "RUSTDOC",
    "RUSTC_WRAPPER",
    "RUSTC_WORKSPACE_WRAPPER",
    "CARGO_BUILD_RUSTC",
    "CARGO_BUILD_RUSTDOC",
    "CARGO_BUILD_RUSTC_WRAPPER",
    "CARGO_BUILD_RUSTC_WORKSPACE_WRAPPER",
];

/// Alias admitido en `.cargo/config.toml`: el unico contenido de ese archivo.
pub const ALIAS_X: &str = "run --quiet --package rsm-xtask --";

/// La extension de `rel` en minusculas (NTFS no distingue mayusculas: `a.RS` es `a.rs` para `mod a;`).
pub fn extension(rel: &str) -> String {
    let nombre = rel.rsplit('/').next().unwrap_or(rel);
    nombre.rsplit_once('.').map(|(_, e)| e.to_ascii_lowercase()).unwrap_or_default()
}

/// Carpetas de los paquetes (`Cargo.toml` con `[package]`) entre los archivos del repositorio.
pub fn paquetes(lista: &[Entrada]) -> BTreeSet<String> {
    lista
        .iter()
        .filter_map(|e| {
            let nombre = e.rel.rsplit('/').next().unwrap_or("");
            if !nombre.eq_ignore_ascii_case("Cargo.toml") {
                return None;
            }
            let dir = e.rel.get(..e.rel.len() - nombre.len()).unwrap_or("").trim_end_matches('/');
            let t = std::fs::read_to_string(&e.ruta).ok()?;
            toml::leer(&t)
                .iter()
                .any(|x| x.tabla == ["package"] || (x.tabla.is_empty() && x.clave.first().is_some_and(|k| k == "package")))
                .then(|| dir.to_string())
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

/// Atributos (`#[...]` y `#![...]`, aunque ocupen varias lineas o lleven espacios): inicio, fin y texto compactado.
fn atributos(codigo: &str) -> Vec<(usize, usize, String)> {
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
        let fin = (k + 1).min(b.len());
        out.push((ini, fin, compacto(&codigo[ini..fin]).0));
        i = fin.max(ini + 1);
    }
    out
}

/// Si el atributo compactado usa `clave` como nombre de un meta (`clave(` o `clave=`), tambien dentro de `cfg_attr`.
fn usa_clave(a: &str, clave: &str) -> bool {
    rust::palabras(a, clave).any(|p| matches!(a.as_bytes().get(p + clave.len()), Some(b'(' | b'=')))
}

/// Los atributos internos del principio del archivo (`#![...]`, compactados), antes del primer elemento: los que se
/// aplican al crate entero. Uno dentro de un `mod`, tras un elemento o bajo `cfg_attr` no cuenta.
pub fn atributos_iniciales(codigo: &str) -> Vec<String> {
    let b = codigo.as_bytes();
    let saltar = |i: &mut usize| {
        while *i < b.len() && b[*i].is_ascii_whitespace() {
            *i += 1;
        }
    };
    let mut out = Vec::new();
    let mut i = 0;
    loop {
        saltar(&mut i);
        let ini = i;
        if b.get(i) != Some(&b'#') {
            break;
        }
        i += 1;
        saltar(&mut i);
        if b.get(i) != Some(&b'!') {
            break;
        }
        i += 1;
        saltar(&mut i);
        if b.get(i) != Some(&b'[') {
            break;
        }
        let mut prof = 0usize;
        while i < b.len() {
            match b[i] {
                b'[' => prof += 1,
                b']' => {
                    prof -= 1;
                    if prof == 0 {
                        break;
                    }
                }
                _ => {}
            }
            i += 1;
        }
        i = (i + 1).min(b.len());
        out.push(compacto(&codigo[ini..i]).0);
    }
    out
}

/// Si `esperado` (compactado) esta entre los atributos internos del principio del archivo.
pub fn tiene_atributo(codigo: &str, esperado: &str) -> bool {
    atributos_iniciales(codigo).iter().any(|a| a == esperado)
}

/// La ruta literal que empieza en `texto[i..]` (tras espacios): `"x"`, `r"x"`, `r#"x"#`, o `concat!` de literales y
/// `stringify!(identificador)` (que no puede llevar `/` ni `.`; se pone `X`). `None` si es otra cosa o lleva escapes.
fn ruta_literal(texto: &str, i: usize) -> Option<String> {
    let b = texto.as_bytes();
    let mut i = i;
    let saltar = |i: &mut usize| {
        while *i < b.len() && b[*i].is_ascii_whitespace() {
            *i += 1;
        }
    };
    saltar(&mut i);
    let resto = texto.get(i..)?;
    let cadena = |r: &str| -> Option<(String, usize)> {
        let (ini, cierre) = if let Some(x) = r.strip_prefix('"') {
            (x, "\"".to_string())
        } else {
            let x = r.strip_prefix('r')?;
            let almohadillas = x.len() - x.trim_start_matches('#').len();
            let x = x[almohadillas..].strip_prefix('"')?;
            (x, format!("\"{}", "#".repeat(almohadillas)))
        };
        let fin = ini.find(cierre.as_str())?;
        let s = &ini[..fin];
        (!s.contains('\\')).then(|| (s.to_string(), r.len() - ini.len() + fin + cierre.len()))
    };
    if let Some((s, _)) = cadena(resto) {
        return Some(s);
    }
    let mut r = resto.strip_prefix("concat")?.trim_start().strip_prefix('!')?.trim_start();
    r = r.strip_prefix(['(', '[', '{'])?;
    let mut out = String::new();
    loop {
        r = r.trim_start();
        if let Some((s, n)) = cadena(r) {
            out.push_str(&s);
            r = &r[n..];
        } else {
            let x = r.strip_prefix("stringify")?;
            let x = x.trim_start().strip_prefix('!')?.trim_start().strip_prefix('(')?.trim_start();
            let x = x.strip_prefix('$').unwrap_or(x);
            let n = x.bytes().take_while(|&c| es_ident(c)).count();
            if n == 0 {
                return None;
            }
            r = x[n..].trim_start().strip_prefix(')')?;
            out.push('X');
        }
        r = r.trim_start();
        if let Some(x) = r.strip_prefix(',') {
            r = x;
            if r.trim_start().starts_with([')', ']', '}']) {
                return Some(out);
            }
        } else if r.starts_with([')', ']', '}']) {
            return Some(out);
        } else {
            return None;
        }
    }
}

/// Los cuerpos (entre sus delimitadores) de las `macro_rules!` del codigo.
fn cuerpos_de_macros(codigo: &str) -> Vec<(usize, usize)> {
    let b = codigo.as_bytes();
    let mut out = Vec::new();
    for p in rust::palabras(codigo, "macro_rules") {
        // `macro_rules ! nombre {`: la apertura es el primer delimitador tras el nombre.
        let Some(i) = codigo[p..].find(['(', '[', '{']).map(|i| p + i) else { continue };
        let (abre, cierra) = match b[i] {
            b'(' => (b'(', b')'),
            b'[' => (b'[', b']'),
            _ => (b'{', b'}'),
        };
        let mut prof = 0usize;
        let mut j = i;
        while j < b.len() {
            if b[j] == abre {
                prof += 1;
            } else if b[j] == cierra {
                prof -= 1;
                if prof == 0 {
                    break;
                }
            }
            j += 1;
        }
        out.push((i, j.min(b.len())));
    }
    out
}

/// Si la palabra en `codigo[q..q + n]` (sin `!` detras) puede referirse a la macro: tras `::`, dentro de un `use`,
/// seguida de `as`, o como argumento de otra macro (entre parentesis, corchetes o las llaves de `m! { .. }`).
fn nombra_la_macro(codigo: &str, q: usize, n: usize) -> bool {
    let antes = codigo[..q].trim_end();
    let despues = codigo[q + n..].trim_start();
    if antes.ends_with("::") || despues.starts_with("as ") || despues.starts_with("::") {
        return true;
    }
    // Dentro de un `use ...;`.
    if let Some(u) = rust::palabras(&codigo[..q], "use").last()
        && !codigo[u..q].contains(';')
    {
        return true;
    }
    if despues.starts_with(':') {
        // Un campo o un parametro (`include: bool`).
        return false;
    }
    if !antes.ends_with(['(', '[', '{', ',']) {
        return false;
    }
    // Argumento de algo: es la macro si eso que la envuelve es otra macro (`m!(include_bytes)`, `m! { x, include }`).
    let mut prof = 0i32;
    for (i, c) in antes.char_indices().rev() {
        match c {
            ')' | ']' | '}' => prof += 1,
            '(' | '[' | '{' if prof > 0 => prof -= 1,
            '(' | '[' | '{' => return antes[..i].trim_end().ends_with('!'),
            _ => {}
        }
    }
    false
}

/// La ruta literal de una macro (`include_str!("x")`...) cuyo nombre acaba en `texto[i]`: tras `!` y el delimitador.
fn ruta_de_macro(texto: &str, i: usize) -> Option<String> {
    let r = texto.get(i..)?;
    let r2 = r.trim_start().strip_prefix('!')?.trim_start();
    let r3 = r2.strip_prefix(['(', '[', '{'])?;
    ruta_literal(texto, texto.len() - r3.len())
}

/// Si `destino` (relativo a la carpeta de `rel`) queda dentro del paquete de `rel`, o es codigo comun admitido.
fn en_su_paquete(rel: &str, destino: &str, paquetes: &BTreeSet<String>) -> bool {
    let carpeta = rel.rsplit_once('/').map_or("", |(d, _)| d);
    let Some(r) = resolver(carpeta, destino) else { return false };
    let propio = paquete_de(rel, paquetes);
    propio.is_some() && paquete_de(&r, paquetes) == propio || RUTAS_ENTRE_PAQUETES.iter().any(|(de, a, _)| rel.starts_with(de) && r.starts_with(a))
}

/// Posiciones de `extern` seguido de `{` o de un literal (`"C"`, `r"C"`, `r#"C"#`): bloques y ABI con nombre.
fn externs(codigo: &str) -> Vec<usize> {
    let b = codigo.as_bytes();
    rust::palabras(codigo, "extern")
        .filter(|&p| {
            let mut i = p + "extern".len();
            while b.get(i).is_some_and(|c| c.is_ascii_whitespace()) {
                i += 1;
            }
            match b.get(i) {
                Some(b'{' | b'"') => true,
                Some(b'r' | b'b' | b'c') => {
                    let mut j = i + 1;
                    if b.get(j) == Some(&b'r') {
                        j += 1;
                    }
                    matches!(b.get(j), Some(b'"' | b'#'))
                }
                _ => false,
            }
        })
        .collect()
}

/// Fragmentos de documentacion con su linea: el contenido de `///`, `//!`, `/** */`, `/*! */` y `#[doc = "..."]`.
fn documentacion(texto: &str) -> Vec<(usize, String)> {
    let mut out = Vec::new();
    let mut en_bloque = false;
    for (i, l) in texto.lines().enumerate() {
        let t = l.trim_start();
        if en_bloque {
            out.push((i + 1, t.to_string()));
            if t.contains("*/") {
                en_bloque = false;
            }
            continue;
        }
        if let Some(r) = t.strip_prefix("///").or_else(|| t.strip_prefix("//!")) {
            out.push((i + 1, r.to_string()));
        } else if let Some(r) = t.strip_prefix("/**").or_else(|| t.strip_prefix("/*!")) {
            out.push((i + 1, r.to_string()));
            en_bloque = !r.contains("*/");
        }
    }
    out
}

/// Lineas con `unsafe` dentro de bloques de codigo de un texto de documentacion (Markdown o comentarios): los
/// cercados (```) y los sangrados (cuatro espacios o un tabulador, que rustdoc tambien ejecuta como prueba).
/// `margen` es lo que se quita antes de medir la sangria (el espacio tras `///`).
fn unsafe_en_bloques<'a>(lineas: impl Iterator<Item = (usize, &'a str)>, margen: usize) -> Vec<usize> {
    let mut out = Vec::new();
    let mut dentro = false;
    // Un bloque sangrado empieza tras una linea en blanco (o al principio) y sigue mientras siga sangrado.
    let mut tras_blanco = true;
    let mut en_sangrado = false;
    for (n, l) in lineas {
        let t = l.trim_start();
        if t.starts_with("```") || t.starts_with("~~~") {
            dentro = !dentro;
            tras_blanco = false;
            en_sangrado = false;
            continue;
        }
        if t.is_empty() {
            tras_blanco = true;
            continue;
        }
        let sangria = &l[..l.len() - t.len()];
        let sangrado = sangria.contains('\t') || sangria.len() >= margen + 4;
        en_sangrado = !dentro && sangrado && (tras_blanco || en_sangrado);
        tras_blanco = false;
        if (dentro || en_sangrado) && rust::palabras(t, "unsafe").next().is_some() {
            out.push(n);
        }
    }
    out
}

/// `unsafe` en los ejemplos de un Markdown (los que `#[doc = include_str!(...)]` convertiria en pruebas).
pub fn comprobar_md(rel: &str, texto: &str, paquetes: &BTreeSet<String>) -> Vec<Problema> {
    if crate_unsafe_de(rel, paquetes).is_some() || paquete_de(rel, paquetes).is_none() {
        return Vec::new();
    }
    unsafe_en_bloques(texto.lines().enumerate().map(|(i, l)| (i + 1, l)), 0)
        .into_iter()
        .map(|n| error(rel, n, "unsafe", "`unsafe` en un ejemplo de documentacion fuera de los crates permitidos".into()))
        .collect()
}

/// Reglas de `unsafe` de un archivo `.rs`: `texto` es el original y `codigo` el de [`rust::solo_codigo`].
pub fn comprobar_rs(rel: &str, texto: &str, codigo: &str, paquetes: &BTreeSet<String>) -> Vec<Problema> {
    let mut out = Vec::new();
    let linea = |p: usize| rust::linea_de(codigo, p);
    let lista_de = crate_unsafe_de(rel, paquetes);
    let attrs = atributos(codigo);
    // Dentro de una `macro_rules!`, rustc resuelve `include*!` y `#[path]` desde el archivo de la llamada mas externa,
    // no desde el de la macro: la ruta que se ve aqui no es la que se lee. Se pasa el contenido como argumento.
    for (ini, fin) in cuerpos_de_macros(codigo) {
        let dentro = &codigo[ini..fin];
        for m in ["include", "include_str", "include_bytes"] {
            for q in rust::palabras(dentro, m) {
                out.push(error(
                    rel,
                    linea(ini + q),
                    "unsafe",
                    format!("`{m}` dentro de `macro_rules!`: su ruta se resuelve desde quien la llama; pasa el contenido como argumento"),
                ));
            }
        }
        for (p, _, a) in &attrs {
            if *p >= ini && *p < fin && usa_clave(a, "path") {
                out.push(error(rel, linea(*p), "unsafe", "`#[path]` dentro de `macro_rules!`: su ruta se resuelve desde quien la llama".into()));
            }
        }
    }
    // FFI solo en el crate del sistema operativo: un `#[link]` a una biblioteca con un inicializador corre codigo
    // nativo sin `unsafe` (en la edicion 2021 los bloques `extern` ni siquiera lo pedian).
    if !lista_de.is_some_and(|c| c.ffi) {
        let ffi = |p: usize, que: &str| error(rel, rust::linea_de(codigo, p), "unsafe", format!("{que} fuera de rsm-sys (FFI; RULES, regla 3)"));
        for (p, _, a) in &attrs {
            if usa_clave(a, "link") {
                out.push(ffi(*p, "`#[link]`"));
            }
        }
        for w in ["link_name", "link_ordinal"] {
            for p in rust::palabras(codigo, w) {
                out.push(ffi(p, &format!("`{w}`")));
            }
        }
        for p in externs(codigo) {
            out.push(ffi(p, "`extern` con bloque o ABI"));
        }
    }
    let Some(c) = lista_de else {
        for p in rust::palabras(codigo, "unsafe") {
            out.push(error(rel, linea(p), "unsafe", format!("`unsafe` fuera de los crates permitidos ({}; RULES, regla 3)", lista())));
        }
        for (p, fin, a) in &attrs {
            let baja = ["allow(", "expect(", "warn("].iter().any(|x| a.contains(x));
            if baja && rust::palabras(a, "unsafe_code").next().is_some() {
                out.push(error(rel, linea(*p), "unsafe", format!("se permite `unsafe_code` fuera de los crates permitidos ({})", lista())));
            }
            // `#[doc = "..."]`: su texto es documentacion y puede tener ejemplos.
            let doc = || texto.get(*p..).unwrap_or("").split(']').next().unwrap_or("").replace("\\n", " ").replace("\\t", " ").replace("\\r", " ");
            if (a.starts_with("#[doc=") || a.starts_with("#![doc=")) && rust::palabras(&doc(), "unsafe").next().is_some() {
                out.push(error(rel, linea(*p), "unsafe", "`unsafe` en un `#[doc]` fuera de los crates permitidos".into()));
            }
            // `doc = <macro>!(...)`: solo `include_str!` de un Markdown (que se revisa como tal); otra macro
            // podria traer un ejemplo que no se ve aqui.
            let crudo = &codigo[*p..*fin];
            for q in rust::palabras(crudo, "doc") {
                let r = crudo[q + 3..].trim_start();
                let Some(v) = r.strip_prefix('=') else { continue };
                let v = v.trim_start();
                let literal = v.starts_with('"') || v.starts_with("r\"") || v.starts_with("r#");
                let iv = *p + q + 3 + (crudo[q + 3..].len() - r.len()) + 1 + (r.len() - 1 - v.len());
                let md = v.strip_prefix("include_str").is_some_and(|x| x.trim_start().starts_with('!'))
                    && ruta_de_macro(texto, iv + "include_str".len()).is_some_and(|ruta| extension(&ruta) == "md");
                if !literal && !md {
                    out.push(error(rel, linea(*p), "unsafe", "`doc = <macro>!(...)`: solo `include_str!` de un `.md` del propio paquete".into()));
                }
            }
            // `#[path]` (tambien dentro de `cfg_attr`) solo dentro del propio paquete.
            if usa_clave(a, "path") {
                for q in rust::palabras(crudo, "path") {
                    let r = crudo[q + 4..].trim_start();
                    if !r.starts_with('=') {
                        continue;
                    }
                    let i = *p + q + 4 + (crudo[q + 4..].len() - r.len()) + 1;
                    match ruta_literal(texto, i) {
                        Some(d) if en_su_paquete(rel, &d, paquetes) => {}
                        _ => out.push(error(rel, linea(*p), "unsafe", "`#[path]` fuera del propio paquete: ese codigo no se revisa como suyo".into())),
                    }
                }
            }
        }
        // `include!`, `include_str!` e `include_bytes!` solo con una ruta literal dentro del propio paquete, y sin
        // renombrarlas (`use core::include_bytes as b;` esquivaria esta busqueda).
        let cb = codigo.as_bytes();
        for m in ["include", "include_str", "include_bytes"] {
            for q in rust::palabras(codigo, m) {
                let mut i = q + m.len();
                while cb.get(i).is_some_and(|c| c.is_ascii_whitespace()) {
                    i += 1;
                }
                if cb.get(i) != Some(&b'!') {
                    // Una variable o un campo que se llama asi (`let include = ..`, `o.include`) no es la macro; si lo
                    // es la ruta a ella (`core::include_bytes`), un `use` que la renombre o pasarla a otra macro.
                    if nombra_la_macro(codigo, q, m.len()) {
                        out.push(error(rel, linea(q), "unsafe", format!("`{m}` sin `!`: no se puede renombrar ni pasar a otra macro")));
                    }
                    continue;
                }
                i += 1;
                while cb.get(i).is_some_and(|c| c.is_ascii_whitespace()) {
                    i += 1;
                }
                if !matches!(cb.get(i), Some(b'(' | b'[' | b'{')) {
                    out.push(error(rel, linea(q), "unsafe", format!("`{m}!` sin argumentos reconocibles")));
                    continue;
                }
                match ruta_literal(texto, i + 1) {
                    Some(d) if en_su_paquete(rel, &d, paquetes) => {}
                    Some(d) => {
                        out.push(error(rel, linea(q), "unsafe", format!("`{m}!(\"{d}\")` fuera del propio paquete: ese archivo no se revisa como suyo")))
                    }
                    None => out.push(error(rel, linea(q), "unsafe", format!("`{m}!` con una ruta que no es literal: no se puede comprobar adonde apunta"))),
                }
            }
        }
        // Una macro procedural emite codigo que el lint `unsafe_code` del crate que la usa no ve.
        for p in rust::palabras(codigo, "proc_macro") {
            out.push(error(rel, linea(p), "unsafe", "`proc_macro` prohibido: sus expansiones esquivan `forbid(unsafe_code)` (RULES, regla 3)".into()));
        }
        // Los ejemplos de la documentacion son pruebas que compila rustdoc aparte.
        let doc = documentacion(texto);
        for n in unsafe_en_bloques(doc.iter().map(|(n, l)| (*n, l.as_str())), 1) {
            out.push(error(rel, n, "unsafe", "`unsafe` en un ejemplo de documentacion fuera de los crates permitidos".into()));
        }

        return out;
    };
    let comp = compacto(codigo);
    for v in c.vetado {
        for p in buscar_compacto(&comp, v) {
            out.push(error(rel, linea(p), "unsafe", format!("`{v}` vetado en {} ({})", c.dir, c.motivo)));
        }
    }
    // Su codigo vive en su carpeta: nada de `include!`, ni el identificador (por si se renombra con `use` o se pasa a
    // otra macro). En `rsm-sys` se admite como nombre de un parametro (`include: *mut c_void`, de `D3DCompile`).
    let cb = codigo.as_bytes();
    for p in rust::palabras(codigo, "include") {
        let mut i = p + "include".len();
        while cb.get(i).is_some_and(|c| c.is_ascii_whitespace()) {
            i += 1;
        }
        let parametro = cb.get(i) == Some(&b':') && cb.get(i + 1) != Some(&b':');
        if c.no_std || !parametro {
            out.push(error(rel, linea(p), "unsafe", format!("`include` vetado en {}: el codigo de fuera de su carpeta no se revisa", c.dir)));
        }
    }
    if c.no_std {
        for p in buscar_compacto(&comp, "extern crate") {
            out.push(error(rel, linea(p), "unsafe", format!("`extern crate` en {}: es `#![no_std]` del todo", c.dir)));
        }
        if rel == format!("{}/src/lib.rs", c.dir) && !tiene_atributo(codigo, "#![no_std]") {
            out.push(error(rel, 1, "unsafe", format!("{} ha de ser `#![no_std]`", c.dir)));
        }
    }
    for (p, _, a) in &attrs {
        if !usa_clave(a, "path") {
            continue;
        }
        // `#[path]` (tambien dentro de `cfg_attr`) solo a un archivo de la misma carpeta, y solo donde se admite.
        let valor = texto.get(*p..).unwrap_or("").split(']').next().unwrap_or("");
        let valor = valor.split('"').nth(1).unwrap_or("");
        let fuera = valor.is_empty() || valor.contains(['/', '\\', ':']) || valor.contains("..");
        if !c.path || fuera {
            out.push(error(rel, linea(*p), "unsafe", format!("`path` en un atributo de {}: el codigo de fuera de su carpeta no se revisa", c.dir)));
        }
    }
    out
}

/// Claves de un manifiesto aplanadas: tabla, clave y las de las tablas en linea, con su valor.
fn claves(e: &[toml::Entrada]) -> Vec<(Vec<String>, Valor, usize)> {
    fn rec(base: Vec<String>, v: &Valor, linea: usize, out: &mut Vec<(Vec<String>, Valor, usize)>) {
        if let Valor::Tabla(t) = v {
            for (k, v) in t {
                let mut b = base.clone();
                b.extend(k.iter().cloned());
                rec(b, v, linea, out);
            }
        }
        out.push((base, v.clone(), linea));
    }
    let mut out = Vec::new();
    for x in e {
        let mut k = x.tabla.clone();
        k.extend(x.clave.iter().cloned());
        rec(k, &x.valor, x.linea, &mut out);
    }
    out
}

/// Una lista de caracteristicas con `pruebas` o `crate/pruebas` (o `crate?/pruebas`).
fn nombra_pruebas(v: &Valor) -> bool {
    match v {
        Valor::Arreglo(l) => l.iter().any(nombra_pruebas),
        Valor::Cadena(c) => c == "pruebas" || c.ends_with("/pruebas"),
        _ => false,
    }
}

/// Reglas de `unsafe` de un manifiesto. `texto` es el original (para lo que el lector de TOML no entiende).
pub fn comprobar_manifiesto(rel: &str, texto: &str, e: &[toml::Entrada]) -> Vec<Problema> {
    let mut out = Vec::new();
    // Falla cerrado: lo que este lector no entiende podria esconder (o fingir) una tabla.
    for (l, m) in toml::problemas(texto) {
        out.push(error(rel, l, "toml", m));
    }
    let dir = rel.strip_suffix("/Cargo.toml").unwrap_or("");
    let de_la_lista = CRATES_UNSAFE.iter().any(|c| c.dir == dir);
    let planas = claves(e);
    let hay = |k: &[&str], v: &Valor| planas.iter().any(|(c, x, _)| c == k && x == v);
    for (k, v, linea) in &planas {
        if k.last().is_some_and(|x| x == "proc-macro" || x == "proc_macro") {
            out.push(error(rel, *linea, "unsafe", "macros procedurales prohibidas: sus expansiones esquivan `forbid(unsafe_code)`".into()));
        }
        // El codigo de un crate de la lista vive en su carpeta, sin rutas a mano.
        let objetivo = k.first().is_some_and(|t| matches!(t.as_str(), "lib" | "bin" | "test" | "example" | "bench"));
        // La edicion es la del workspace en todos los objetivos (`[lib] edition = "2021"` volveria a admitir bloques
        // `extern` sin `unsafe`).
        if objetivo && k.last().is_some_and(|x| x == "edition") {
            out.push(error(rel, *linea, "edicion", "`edition` en un objetivo: todos usan la del workspace".into()));
        }
        if de_la_lista && objetivo && k.last().is_some_and(|x| x == "path") {
            out.push(error(rel, *linea, "unsafe", format!("{dir} no puede fijar rutas de codigo: lo de fuera de su carpeta no se revisa")));
        }
        // Los ganchos de prueba (uno cambia en que raiz TLS se confia) no llegan al binario: solo los activan otra
        // caracteristica `pruebas` o una dependencia de desarrollo.
        let caracteristica = k.first().is_some_and(|t| t == "features") && k.get(1).is_some_and(|c| c != "pruebas");
        let normal = k.first().is_some_and(|t| t != "features") && !k.iter().any(|t| t == "dev-dependencies");
        if (caracteristica || normal) && !matches!(v, Valor::Tabla(_)) && nombra_pruebas(v) {
            out.push(error(rel, *linea, "pruebas", "la caracteristica `pruebas` solo la activan las dependencias de desarrollo".into()));
        }
        // El script de compilacion solo puede ser el `build.rs` por defecto; `build = false` lo apaga y se admite.
        if k == &["package", "build"] && v != &Valor::Bool(false) {
            out.push(error(rel, *linea, "build", "`build =` en el manifiesto: el script solo puede ser el `build.rs` por defecto".into()));
        }
    }
    let es_paquete = planas.iter().any(|(k, _, _)| k.first().is_some_and(|t| t == "package"));
    if es_paquete {
        // La edicion 2024 exige `unsafe` en `#[no_mangle]`, `#[link_section]` y los bloques `extern`.
        if !hay(&["package", "edition", "workspace"], &Valor::Bool(true)) {
            out.push(error(rel, 1, "edicion", "falta `edition.workspace = true` (la edicion del workspace, 2024)".into()));
        }
        if !de_la_lista && !hay(&["lints", "workspace"], &Valor::Bool(true)) {
            out.push(error(rel, 1, "lints", "falta `[lints] workspace = true` (los lints del workspace prohiben `unsafe`)".into()));
        }
    }
    if rel == "Cargo.toml" && planas.iter().any(|(k, _, _)| k.first().is_some_and(|t| t == "workspace")) {
        if !hay(&["workspace", "lints", "rust", "unsafe_code"], &Valor::Cadena("forbid".into())) {
            out.push(error(rel, 1, "lints", "los lints del workspace han de tener `unsafe_code = \"forbid\"` (RULES, regla 3)".into()));
        }
        if !hay(&["workspace", "package", "edition"], &Valor::Cadena("2024".into())) {
            out.push(error(rel, 1, "edicion", "`[workspace.package]` ha de tener `edition = \"2024\"`".into()));
        }
    }
    out
}

/// `.cargo/config.toml` (o `.cargo/config`): solo el alias `x`, con su texto exacto.
pub fn comprobar_config_cargo(rel: &str, texto: &str) -> Vec<Problema> {
    let mut out: Vec<Problema> = toml::problemas(texto).into_iter().map(|(l, m)| error(rel, l, "unsafe", m)).collect();
    for x in toml::leer(texto) {
        let mut k = x.tabla.clone();
        k.extend(x.clave.iter().cloned());
        if k != ["alias", "x"] || x.valor != Valor::Cadena(ALIAS_X.into()) {
            out.push(error(rel, x.linea, "unsafe", format!("`{}`: en la configuracion de Cargo solo se admite `[alias] x = \"{ALIAS_X}\"`", k.join("."))));
        }
    }
    out
}

/// Flujos y guiones de CI: nada que baje los lints (`--cap-lints`, o `-A`/`--allow` en `RUSTFLAGS`).
pub fn comprobar_ci(rel: &str, texto: &str) -> Vec<Problema> {
    let mut out = Vec::new();
    for (i, l) in texto.lines().enumerate() {
        let bajo = l.to_ascii_lowercase();
        let flags = bajo.contains("rustflags") || bajo.contains("rustdocflags");
        // Por palabras sueltas (`-A x`, `-Ax`, `--allow=x`), para no confundir `cygpath -w` o `--remap-path-prefix`.
        let palabras = l.split(|c: char| c.is_whitespace() || matches!(c, '"' | '\'' | '[' | ']' | ',' | '=' | '(' | ')' | '\x1f'));
        let baja = bajo.contains("cap-lints")
            || (flags && palabras.clone().any(|w| w.starts_with("-A") || w.starts_with("--allow") || w == "-W" || w.starts_with("--warn")));
        if baja {
            out.push(error(rel, i + 1, "unsafe", "CI no puede bajar los lints (`--cap-lints`, `-A` en `RUSTFLAGS`)".into()));
        }
        for v in VARIABLES_DE_COMPILADOR {
            for p in rust::palabras(l, v) {
                if l[p + v.len()..].trim_start().starts_with([':', '=']) {
                    out.push(error(rel, i + 1, "unsafe", format!("`{v}` en CI: cambiaria o envolveria el compilador")));
                }
            }
        }
    }
    out
}
/// Ruta relativa con `/` dentro de la raiz, o `None` si sale de ella.
pub(crate) fn resolver(base: &str, p: &str) -> Option<String> {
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

/// Raices de los objetivos de un paquete en disco, como las descubre Cargo (y con cualquier mayuscula en la
/// extension): biblioteca, binarios, pruebas, ejemplos, bancos y script, mas las rutas fijadas en el manifiesto.
pub fn raices_de_objetivos(raiz: &Path, dir: &str) -> Vec<String> {
    let base = raiz.join(dir);
    let mut v = BTreeSet::new();
    for f in ["src/lib.rs", "src/main.rs", "build.rs"] {
        if base.join(f).is_file() {
            v.insert(format!("{dir}/{f}"));
        }
    }
    for sub in ["src/bin", "tests", "examples", "benches"] {
        let Ok(rd) = std::fs::read_dir(base.join(sub)) else { continue };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            let es_dir = e.file_type().is_ok_and(|t| t.is_dir());
            if !es_dir && extension(&n) == "rs" {
                v.insert(format!("{dir}/{sub}/{n}"));
            } else if es_dir && e.path().join("main.rs").is_file() {
                v.insert(format!("{dir}/{sub}/{n}/main.rs"));
            }
        }
    }
    if let Ok(t) = std::fs::read_to_string(base.join("Cargo.toml")) {
        for (k, val, _) in claves(&toml::leer(&t)) {
            let objetivo = k.first().is_some_and(|t| matches!(t.as_str(), "lib" | "bin" | "test" | "example" | "bench"));
            if objetivo
                && k.last().is_some_and(|x| x == "path")
                && let Some(p) = val.cadena().and_then(|p| resolver(dir, p))
            {
                v.insert(p);
            }
        }
    }
    v.into_iter().collect()
}

/// Comprobaciones en disco, sin `.gitignore` ni atajos: scripts de compilacion, atributos de las raices de los
/// objetivos, binarios versionados, `.rs` escondidos y enlaces simbolicos en `crates/`.
pub fn comprobar_disco(raiz: &Path, g: &Grafo, lista: &[Entrada], omitidos: &[String]) -> Vec<Problema> {
    let mut out = Vec::new();
    for c in g.crates.values() {
        // Como Cargo: `build.rs` en la carpeta del paquete (en NTFS, con cualquier mayuscula).
        let script = raiz.join(&c.dir).join("build.rs");
        let rel = format!("{}/build.rs", c.dir);
        if script.is_file() {
            match SCRIPTS_DE_COMPILACION.iter().find(|s| s.dir == c.dir) {
                None => out.push(error(&rel, 1, "build", format!("script de compilacion en {}, que no esta en SCRIPTS_DE_COMPILACION", c.dir))),
                Some(s) => {
                    let t = std::fs::read_to_string(&script).unwrap_or_default().replace("\r\n", "\n");
                    if t != s.texto {
                        out.push(error(
                            &rel,
                            1,
                            "build",
                            format!("el script de {} no es el aprobado ({}): cambiar la copia de crates/xtask/src/confinamiento.rs", c.dir, s.motivo),
                        ));
                    }
                }
            }
        }
        if CRATES_UNSAFE.iter().any(|u| u.dir == c.dir) {
            continue;
        }
        // Defensa por si el manifiesto se leyera distinto que Cargo: el atributo en cada raiz.
        for r in raices_de_objetivos(raiz, &c.dir) {
            let Ok(t) = std::fs::read_to_string(raiz.join(&r)) else {
                out.push(error(&r, 1, "unsafe", "raiz de objetivo que no se puede leer".into()));
                continue;
            };
            let codigo = rust::solo_codigo(&t);
            if !tiene_atributo(&codigo, "#![forbid(unsafe_code)]") {
                out.push(error(&r, 1, "unsafe", "falta `#![forbid(unsafe_code)]` en la raiz del objetivo".into()));
            }
            if r == format!("{}/src/lib.rs", c.dir) && !tiene_atributo(&codigo, "#![doc(test(attr(forbid(unsafe_code))))]") {
                out.push(error(&r, 1, "unsafe", "falta `#![doc(test(attr(forbid(unsafe_code))))]` (los ejemplos de la documentacion)".into()));
            }
        }
    }
    for e in lista {
        if es_binario(&e.rel, &e.ruta) && !BINARIOS_PERMITIDOS.iter().any(|(r, _)| *r == e.rel) {
            out.push(error(&e.rel, 1, "binario", "binario enlazable o ejecutable versionado: puede correr codigo nativo sin `unsafe`".into()));
        }
        if es_toolchain(&e.rel) {
            out.push(error(&e.rel, 1, "unsafe", "archivo `rust-toolchain`: fijaria (o cambiaria por otro ejecutable) el compilador".into()));
        }
    }
    for n in ARCHIVOS_DE_TOOLCHAIN {
        if raiz.join(n).exists() && !lista.iter().any(|e| e.rel == *n) {
            out.push(error(n, 1, "unsafe", "archivo `rust-toolchain` (aunque no se versione): fijaria el compilador".into()));
        }
    }
    // Lo que el recorrido no miro, este donde este: un `.rs` o un binario enlazable escondido es error. Solo se salta
    // la carpeta de compilacion de este mismo xtask (la de `CARGO_TARGET_DIR` o `target/`), con un aviso.
    let propio = std::env::current_exe().ok();
    for o in omitidos {
        let ruta = raiz.join(o);
        let es_la_nuestra = propio
            .as_ref()
            .is_some_and(|exe| std::fs::canonicalize(&ruta).is_ok_and(|r| exe.starts_with(&r) || std::fs::canonicalize(exe).is_ok_and(|e| e.starts_with(&r))));
        if es_la_nuestra {
            out.push(aviso(o, 0, "recorrido", "carpeta de compilacion de este xtask: no se revisa".into()));
        } else {
            out.extend(omitido(raiz, o));
        }
    }
    out
}

/// Si es un binario enlazable o ejecutable: por la extension (sin distinguir mayusculas) o por ser un archivo `ar`.
fn es_binario(rel: &str, ruta: &Path) -> bool {
    if EXTENSIONES_BINARIAS.contains(&extension(rel).as_str()) {
        return true;
    }
    let mut b = [0u8; 8];
    let n = std::fs::File::open(ruta).ok().and_then(|mut f| std::io::Read::read(&mut f, &mut b).ok()).unwrap_or(0);
    b[..n].starts_with(b"!<arch>")
}

fn es_toolchain(rel: &str) -> bool {
    let n = rel.rsplit('/').next().unwrap_or(rel);
    ARCHIVOS_DE_TOOLCHAIN.iter().any(|t| n.eq_ignore_ascii_case(t))
}

/// Una ruta que el recorrido no miro (un enlace simbolico, una carpeta de compilacion o algo que ignora
/// `.gitignore`): se recorre entera y es error todo lo que se podria compilar o enlazar sin revisar.
fn omitido(raiz: &Path, rel: &str) -> Vec<Problema> {
    let mut out = Vec::new();
    let p = raiz.join(rel);
    let Ok(meta) = std::fs::symlink_metadata(&p) else { return out };
    let nombre = rel.rsplit('/').next().unwrap_or(rel);
    if rel.starts_with("crates/") && meta.is_dir() && (nombre == "target" || nombre.starts_with("target-")) {
        out.push(error(rel, 0, "unsafe", "carpeta de compilacion dentro de crates/: no se revisa (usa CARGO_TARGET_DIR fuera)".into()));
        return out;
    }
    let mut pendientes = vec![(p, rel.to_string())];
    while let Some((ruta, r)) = pendientes.pop() {
        let Ok(m) = std::fs::symlink_metadata(&ruta) else { continue };
        if m.file_type().is_symlink() {
            out.push(error(&r, 0, "unsafe", "enlace simbolico: su destino no se revisa".into()));
        } else if m.is_dir() {
            for e in std::fs::read_dir(&ruta).into_iter().flatten().flatten() {
                pendientes.push((e.path(), format!("{r}/{}", e.file_name().to_string_lossy())));
            }
        } else {
            let n = r.rsplit('/').next().unwrap_or(&r);
            let manifiesto = r.starts_with("crates/") && n.eq_ignore_ascii_case("Cargo.toml");
            if extension(&r) == "rs" || manifiesto || es_binario(&r, &ruta) || es_toolchain(&r) {
                out.push(error(&r, 0, "unsafe", "codigo o binario enlazable escondido (.gitignore o carpeta de compilacion): no se revisa".into()));
            }
        }
    }
    out
}

#[cfg(test)]
#[path = "confinamiento_pruebas.rs"]
mod pruebas;
