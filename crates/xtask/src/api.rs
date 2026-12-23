//! `cargo x api`: interfaz publica de cada crate en `api/<crate>.txt`.
//!
//! Analizador propio y tolerante (sin `syn`): recorre los modulos desde `src/lib.rs`, separa los items
//! de primer nivel y anota los `pub` alcanzables desde la raiz (por modulos `pub` o por `pub use`):
//! firmas de funciones, tipos con sus campos publicos y variantes, rasgos con sus items, constantes,
//! alias, macros exportadas, reexportaciones y los `impl` de los tipos exportados. Las invocaciones de
//! macros de primer nivel (`wire_enum! { pub enum ... }`) se leen como si su cuerpo fuera codigo.
//! Busca precision razonable, no perfeccion: lo que no entiende lo ignora sin fallar.

use crate::rust;
use std::collections::{BTreeMap, BTreeSet};
use std::path::{Path, PathBuf};

pub const CARPETA: &str = "api";

/// Un item de primer nivel: atributos, cabecera (antes del cuerpo) y cuerpo entre llaves.
#[derive(Debug, Clone)]
struct Item {
    attrs: Vec<String>,
    cabecera: String,
    cuerpo: Option<String>,
    /// Cuerpo sin limpiar (para `#[path]` y similares no hace falta; se guarda para submodulos en linea).
    cuerpo_crudo: Option<String>,
}

/// Parte un bloque de codigo limpio (sin comentarios ni cadenas) en items de primer nivel.
fn partir(codigo: &str, crudo: &str) -> Vec<Item> {
    let b = codigo.as_bytes();
    let mut out = Vec::new();
    let mut attrs = Vec::new();
    let mut i = 0;
    while i < b.len() {
        let c = b[i];
        if c.is_ascii_whitespace() || c == b';' {
            i += 1;
            continue;
        }
        if c == b'#' {
            // Atributo: `#[...]` o `#![...]`.
            let ini = i;
            let mut j = i + 1;
            if b.get(j) == Some(&b'!') {
                j += 1;
            }
            if b.get(j) != Some(&b'[') {
                i += 1;
                continue;
            }
            let fin = cierre(b, j, b'[', b']').unwrap_or(b.len() - 1);
            if b[ini + 1] != b'!' {
                attrs.push(crudo.get(ini..=fin).unwrap_or("").to_string());
            }
            i = fin + 1;
            continue;
        }
        // Cabecera hasta `;` o `{` fuera de parentesis y corchetes.
        let ini = i;
        let mut prof = 0i32;
        let mut j = i;
        let mut cuerpo = None;
        while j < b.len() {
            match b[j] {
                b'(' | b'[' => prof += 1,
                b')' | b']' => prof -= 1,
                b';' if prof <= 0 => break,
                b'{' if prof <= 0 => {
                    let fin = cierre(b, j, b'{', b'}').unwrap_or(b.len() - 1);
                    // Las llaves de `use a::{b, c};` no son un cuerpo.
                    if sin_visibilidad(&codigo[ini..j]).starts_with("use ") {
                        j = fin + 1;
                        continue;
                    }
                    cuerpo = Some((j + 1, fin));
                    break;
                }
                _ => {}
            }
            j += 1;
        }
        let cabecera = codigo[ini..j.min(b.len())].to_string();
        let (cuerpo_t, cuerpo_c, fin) = match cuerpo {
            Some((a, f)) => (Some(codigo[a..f].to_string()), Some(crudo.get(a..f).unwrap_or("").to_string()), f + 1),
            None => (None, None, j + 1),
        };
        out.push(Item { attrs: std::mem::take(&mut attrs), cabecera, cuerpo: cuerpo_t, cuerpo_crudo: cuerpo_c });
        i = fin;
    }
    out
}

/// Posicion del cierre que corresponde a la apertura en `i`.
fn cierre(b: &[u8], i: usize, abre: u8, cierra: u8) -> Option<usize> {
    let mut prof = 0i32;
    for (k, &c) in b.iter().enumerate().skip(i) {
        if c == abre {
            prof += 1;
        } else if c == cierra {
            prof -= 1;
            if prof == 0 {
                return Some(k);
            }
        }
    }
    None
}

/// Espacios normalizados y sin comas finales, para que el formato no cambie la interfaz.
pub fn normalizar(s: &str) -> String {
    let t = s.split_whitespace().collect::<Vec<_>>().join(" ");
    let mut t = t.replace("\" \"", "\"\"");
    for (a, b) in [
        ("( ", "("),
        (" )", ")"),
        ("[ ", "["),
        (" ]", "]"),
        ("< ", "<"),
        (" >", ">"),
        (" ,", ","),
        (",)", ")"),
        (",]", "]"),
        (",>", ">"),
        (", }", " }"),
        (",}", "}"),
        (" :", ":"),
    ] {
        while t.contains(a) {
            t = t.replace(a, b);
        }
    }
    t.replace(" ::", "::").trim().to_string()
}

/// Separa por comas de primer nivel (para campos y variantes).
fn partir_comas(s: &str) -> Vec<String> {
    let mut out = Vec::new();
    // Parentesis, corchetes y llaves por un lado y genericos por otro: un `>` suelto en una
    // expresion no puede cerrar un parentesis.
    let (mut prof, mut generico) = (0i32, 0i32);
    let mut actual = String::new();
    let cs: Vec<char> = s.chars().collect();
    let en = |k: usize| cs.get(k).copied().unwrap_or(' ');
    let mut k = 0;
    while k < cs.len() {
        let c = cs[k];
        // Un desplazamiento (` << `, ` >> `) va entre espacios; los `>>` de `Vec<Vec<u8>>`, no.
        if (c == '<' || c == '>') && en(k + 1) == c && k > 0 && cs[k - 1] == ' ' && en(k + 2) == ' ' {
            actual.extend([c, c]);
            k += 2;
            continue;
        }
        // `->` y `=>` no cierran genericos.
        let flecha = c == '>' && k > 0 && (cs[k - 1] == '-' || cs[k - 1] == '=');
        match c {
            '(' | '[' | '{' => prof += 1,
            ')' | ']' | '}' => prof -= 1,
            '<' => generico += 1,
            '>' if !flecha && generico > 0 => generico -= 1,
            ',' if prof <= 0 && generico <= 0 => {
                out.push(std::mem::take(&mut actual));
                k += 1;
                continue;
            }
            _ => {}
        }
        actual.push(c);
        k += 1;
    }
    out.push(actual);
    out.into_iter().map(|x| quitar_attrs(&x)).map(|x| normalizar(&x)).filter(|x| !x.is_empty()).collect()
}

fn quitar_attrs(s: &str) -> String {
    let b = s.as_bytes();
    let mut out = String::new();
    let mut i = 0;
    while i < b.len() {
        if b[i] == b'#' && b.get(i + 1) == Some(&b'[') {
            i = cierre(b, i + 1, b'[', b']').map_or(b.len(), |f| f + 1);
            continue;
        }
        out.push(b[i] as char);
        i += 1;
    }
    out
}

/// Visibilidad: `Some(true)` si es `pub` sin restricciones, `Some(false)` si es `pub(...)`, `None` si privada.
fn publico(cab: &str) -> Option<bool> {
    let t = cab.trim_start();
    let r = t.strip_prefix("pub")?;
    if r.starts_with(|c: char| c.is_alphanumeric() || c == '_') {
        return None;
    }
    Some(!r.trim_start().starts_with('('))
}

fn sin_visibilidad(cab: &str) -> String {
    let t = cab.trim_start();
    let Some(r) = t.strip_prefix("pub") else { return t.to_string() };
    let r = r.trim_start();
    if r.starts_with('(') {
        let b = r.as_bytes();
        let fin = cierre(b, 0, b'(', b')').unwrap_or(0);
        return r[fin + 1..].trim_start().to_string();
    }
    r.to_string()
}

/// Palabra clave del item (`fn`, `struct`...) y nombre.
fn clase(cab: &str) -> Option<(&'static str, String)> {
    let t = sin_visibilidad(cab);
    let palabras: Vec<&str> =
        t.split(|c: char| c.is_whitespace() || c == '<' || c == '(' || c == ':' || c == '=' || c == '{').filter(|s| !s.is_empty()).collect();
    for (k, p) in palabras.iter().enumerate() {
        let clave: &'static str = match *p {
            "fn" => "fn",
            "struct" => "struct",
            "enum" => "enum",
            "union" => "union",
            "trait" => "trait",
            "type" => "type",
            "const" if palabras.get(k + 1) != Some(&"fn") && palabras.get(k + 1) != Some(&"unsafe") => "const",
            "static" => "static",
            "mod" => "mod",
            "use" => "use",
            "impl" => return Some(("impl", String::new())),
            "macro_rules!" => "macro",
            "unsafe" | "async" | "extern" | "const" | "default" | "auto" => continue,
            _ if p.starts_with('"') => continue,
            x if x.ends_with('!') => return Some(("invocacion", x.trim_end_matches('!').to_string())),
            _ => return None,
        };
        let nombre = palabras.get(k + 1).map(|n| n.trim_end_matches('!').to_string()).unwrap_or_default();
        return Some((clave, nombre));
    }
    None
}

fn tiene_attr(item: &Item, f: impl Fn(&str) -> bool) -> bool {
    item.attrs.iter().any(|a| f(&a.split_whitespace().collect::<String>()))
}

fn es_de_prueba(item: &Item) -> bool {
    tiene_attr(item, |a| a.starts_with("#[cfg(test") || a == "#[test]" || a.starts_with("#[cfg(all(test"))
}

#[derive(Debug, Default)]
struct Modulo {
    publico: bool,
    /// Items publicos: nombre -> lineas de su firma.
    items: BTreeMap<String, Vec<String>>,
    /// `pub use`: (ruta, nombre o `*`).
    usos: Vec<(Vec<String>, String)>,
    hijos: BTreeSet<String>,
}

#[derive(Debug, Default)]
struct Crate {
    modulos: BTreeMap<String, Modulo>,
    /// (nombre del tipo, cabecera del impl, metodos publicos)
    impls: Vec<(String, String, Vec<String>)>,
}

fn unir(base: &str, nombre: &str) -> String {
    if base.is_empty() { nombre.to_string() } else { format!("{base}::{nombre}") }
}

/// Archivo de un submodulo declarado en `archivo`.
fn archivo_de_mod(archivo: &Path, nombre: &str, item: &Item) -> Option<PathBuf> {
    for a in &item.attrs {
        let a2: String = a.split_whitespace().collect();
        if let Some(r) = a2.strip_prefix("#[path=\"") {
            let ruta = r.trim_end_matches("\"]");
            return Some(archivo.parent()?.join(ruta));
        }
    }
    let dir = archivo.parent()?;
    let nombre_archivo = archivo.file_name()?.to_string_lossy();
    let base = if matches!(nombre_archivo.as_ref(), "lib.rs" | "main.rs" | "mod.rs") { dir.to_path_buf() } else { dir.join(archivo.file_stem()?) };
    [base.join(format!("{nombre}.rs")), base.join(nombre).join("mod.rs")].into_iter().find(|p| p.is_file())
}

fn leer_modulo(c: &mut Crate, ruta: &str, publico_mod: bool, codigo: &str, crudo: &str, archivo: &Path, prof: usize) {
    if prof > 32 {
        return;
    }
    c.modulos.entry(ruta.to_string()).or_default().publico = publico_mod;
    for item in partir(codigo, crudo) {
        if es_de_prueba(&item) {
            continue;
        }
        let Some((clase_, nombre)) = clase(&item.cabecera) else { continue };
        let vis = publico(&item.cabecera);
        let cab = normalizar(&sin_visibilidad(&item.cabecera));
        match clase_ {
            "mod" => {
                let sub = unir(ruta, &nombre);
                let es_pub = publico_mod && vis == Some(true);
                c.modulos.entry(ruta.to_string()).or_default().hijos.insert(nombre.clone());
                match (&item.cuerpo, &item.cuerpo_crudo) {
                    (Some(cu), Some(cc)) => leer_modulo(c, &sub, es_pub, cu, cc, archivo, prof + 1),
                    _ => {
                        if let Some(f) = archivo_de_mod(archivo, &nombre, &item)
                            && let Ok(t) = std::fs::read_to_string(&f)
                        {
                            let limpio = rust::solo_codigo(&t);
                            leer_modulo(c, &sub, es_pub, &limpio, &t, &f, prof + 1);
                        }
                    }
                }
            }
            "invocacion" => {
                // Cuerpo de una macro de primer nivel: se lee como codigo del mismo modulo.
                if let (Some(cu), Some(cc)) = (&item.cuerpo, &item.cuerpo_crudo) {
                    leer_cuerpo_macro(c, ruta, publico_mod, cu, cc, archivo, prof);
                }
            }
            "impl" => {
                let tipo = tipo_de_impl(&cab);
                let mut metodos = Vec::new();
                if !cab.contains(" for ")
                    && let (Some(cu), Some(cc)) = (&item.cuerpo, &item.cuerpo_crudo)
                {
                    for m in partir(cu, cc) {
                        if publico(&m.cabecera) == Some(true) && !es_de_prueba(&m) {
                            metodos.push(normalizar(&sin_visibilidad(&m.cabecera)));
                        }
                    }
                }
                c.impls.push((tipo, cab, metodos));
            }
            "macro" => {
                if tiene_attr(&item, |a| a.starts_with("#[macro_export")) {
                    c.modulos.entry(String::new()).or_default().items.insert(nombre.clone(), vec![format!("macro {nombre}!")]);
                }
            }
            _ if vis != Some(true) => {}
            "use" => {
                let m = c.modulos.entry(ruta.to_string()).or_default();
                for (camino, n) in arbol_use(cab.trim_start_matches("use").trim()) {
                    m.usos.push((camino, n));
                }
                m.items.insert(format!("use {cab}"), vec![cab.clone()]);
            }
            _ => {
                let mut lineas = vec![quitar_inicializador(&cab, clase_)];
                if let Some(cu) = &item.cuerpo {
                    match clase_ {
                        "struct" | "union" => {
                            for campo in partir_comas(cu) {
                                if publico(&campo) == Some(true) {
                                    lineas.push(format!("{nombre}.{}", sin_visibilidad(&campo)));
                                }
                            }
                        }
                        "enum" => {
                            for v in partir_comas(cu) {
                                lineas.push(format!("{nombre}::{v}"));
                            }
                        }
                        "trait" => {
                            for t in partir(cu, item.cuerpo_crudo.as_deref().unwrap_or("")) {
                                lineas.push(format!("{nombre}: {}", normalizar(&t.cabecera)));
                            }
                        }
                        _ => {}
                    }
                }
                c.modulos.entry(ruta.to_string()).or_default().items.insert(nombre, lineas);
            }
        }
    }
}

fn leer_cuerpo_macro(c: &mut Crate, ruta: &str, publico_mod: bool, cu: &str, cc: &str, archivo: &Path, prof: usize) {
    // Variantes de `wire_enum!`: `Nombre = 1 { campos }` dentro del enum se ven como texto; basta con
    // leer el cuerpo como items.
    leer_modulo_sin_reiniciar(c, ruta, publico_mod, cu, cc, archivo, prof + 1);
}

fn leer_modulo_sin_reiniciar(c: &mut Crate, ruta: &str, publico_mod: bool, cu: &str, cc: &str, archivo: &Path, prof: usize) {
    let antes = c.modulos.get(ruta).map(|m| m.publico);
    leer_modulo(c, ruta, publico_mod, cu, cc, archivo, prof);
    if let (Some(p), Some(m)) = (antes, c.modulos.get_mut(ruta)) {
        m.publico = p;
    }
}

fn quitar_inicializador(cab: &str, clase_: &str) -> String {
    if matches!(clase_, "const" | "static") { cab.split(" =").next().unwrap_or(cab).trim().to_string() } else { cab.to_string() }
}

/// Nombre del tipo de `impl<..> Tipo<..>` o `impl Rasgo for Tipo<..>`.
fn tipo_de_impl(cab: &str) -> String {
    let t = cab.trim_start_matches("unsafe ").trim_start_matches("impl");
    // Quita los genericos del impl.
    let t = t.trim_start();
    let t = if t.starts_with('<') { cierre(t.as_bytes(), 0, b'<', b'>').map_or(t, |f| &t[f + 1..]) } else { t };
    let tras_for = t.split(" for ").last().unwrap_or(t);
    let tipo = tras_for.trim().trim_start_matches('&').trim_start_matches("mut ").trim_start_matches("dyn ");
    let ultimo: String = tipo.split('<').next().unwrap_or("").split(" where").next().unwrap_or("").to_string();
    ultimo.rsplit("::").next().unwrap_or("").trim().to_string()
}

/// `a::b::{c, d as e, f::*}` -> [(["a","b"], "c"), (["a","b"], "e"), (["a","b","f"], "*")]
fn arbol_use(s: &str) -> Vec<(Vec<String>, String)> {
    let s = s.trim().trim_end_matches(';');
    if let Some(i) = s.find('{') {
        let base: Vec<String> = s[..i].trim_end_matches("::").split("::").filter(|x| !x.is_empty()).map(|x| x.trim().to_string()).collect();
        let fin = cierre(s.as_bytes(), i, b'{', b'}').unwrap_or(s.len() - 1);
        let mut out = Vec::new();
        for parte in partir_comas(&s[i + 1..fin]) {
            for (mut c, n) in arbol_use(&parte) {
                let mut camino = base.clone();
                camino.append(&mut c);
                out.push((camino, n));
            }
        }
        return out;
    }
    let (camino, alias) = match s.split_once(" as ") {
        Some((c, a)) => (c, Some(a.trim())),
        None => (s, None),
    };
    let mut partes: Vec<String> = camino.split("::").map(|x| x.trim().to_string()).filter(|x| !x.is_empty()).collect();
    let Some(ultimo) = partes.pop() else { return Vec::new() };
    if ultimo == "self" {
        let n = partes.last().cloned().unwrap_or_default();
        return vec![(partes, alias.unwrap_or(&n).to_string())];
    }
    let nombre = if ultimo == "*" { "*".to_string() } else { alias.map(str::to_string).unwrap_or(ultimo.clone()) };
    // El nombre local puede diferir del original: se guarda el original al final del camino.
    let mut c = partes;
    if ultimo != "*" {
        c.push(ultimo);
    }
    vec![(c, nombre)]
}

/// Resuelve una ruta de `use` desde el modulo `desde` a (modulo, item); `None` si es de otro crate.
fn resolver(c: &Crate, desde: &str, camino: &[String]) -> Option<String> {
    let mut actual: Vec<String> = if desde.is_empty() { Vec::new() } else { desde.split("::").map(str::to_string).collect() };
    let mut it = camino.iter().peekable();
    match it.peek().map(|s| s.as_str()) {
        Some("crate") => {
            actual.clear();
            it.next();
        }
        Some("self") => {
            it.next();
        }
        Some("super") => {
            while it.peek().map(|s| s.as_str()) == Some("super") {
                actual.pop();
                it.next();
            }
        }
        Some(primero) => {
            let hijos = &c.modulos.get(&actual.join("::"))?.hijos;
            if !hijos.contains(primero) {
                // En la raiz tambien se puede nombrar un modulo hijo de la raiz.
                let raiz = c.modulos.get("")?;
                if !raiz.hijos.contains(primero) {
                    return None;
                }
                actual.clear();
            }
        }
        None => return None,
    }
    for s in it {
        actual.push(s.clone());
    }
    Some(actual.join("::"))
}

/// Interfaz publica de un crate, o `None` si no tiene biblioteca.
pub fn interfaz(dir_crate: &Path) -> Option<Vec<String>> {
    let lib = dir_crate.join("src").join("lib.rs");
    let t = std::fs::read_to_string(&lib).ok()?;
    let mut c = Crate::default();
    leer_modulo(&mut c, "", true, &rust::solo_codigo(&t), &t, &lib, 0);
    let mut out: BTreeSet<String> = BTreeSet::new();
    let mut tipos: BTreeSet<String> = BTreeSet::new();
    let mut anotar = |ruta: &str, nombre: &str, lineas: &[String], out: &mut BTreeSet<String>| {
        let pre = if ruta.is_empty() { String::new() } else { format!("{ruta}: ") };
        for l in lineas {
            out.insert(format!("{pre}{l}"));
        }
        tipos.insert(nombre.to_string());
    };
    // Modulos publicos.
    for (ruta, m) in &c.modulos {
        if !m.publico {
            continue;
        }
        if !ruta.is_empty() {
            out.insert(format!("mod {ruta}"));
        }
        for (n, l) in &m.items {
            anotar(ruta, n, l, &mut out);
        }
    }
    // Reexportaciones desde modulos privados (o desde otros publicos con otro nombre).
    let usos: Vec<(String, Vec<String>, String)> =
        c.modulos.iter().filter(|(_, m)| m.publico).flat_map(|(r, m)| m.usos.iter().map(move |(c2, n)| (r.clone(), c2.clone(), n.clone()))).collect();
    for (desde, camino, nombre) in usos {
        if nombre == "*" {
            if let Some(m) = resolver(&c, &desde, &camino).and_then(|r| c.modulos.get(&r).map(|m| (r, m))) {
                for (n, l) in &m.1.items {
                    anotar(&m.0, n, l, &mut out);
                }
            }
            continue;
        }
        let Some((ultimo, padre)) = camino.split_last() else { continue };
        if let Some(r) = resolver(&c, &desde, padre)
            && let Some(m) = c.modulos.get(&r)
        {
            if let Some(l) = m.items.get(ultimo) {
                anotar(&r, ultimo, l, &mut out);
            } else if m.hijos.contains(ultimo) {
                // Reexporta un modulo entero.
                let sub = unir(&r, ultimo);
                if let Some(ms) = c.modulos.get(&sub) {
                    for (n, l) in &ms.items {
                        anotar(&sub, n, l, &mut out);
                    }
                }
            }
        }
    }
    for (tipo, cab, metodos) in &c.impls {
        if !tipos.contains(tipo) {
            continue;
        }
        out.insert(cab.clone());
        for m in metodos {
            out.insert(format!("{tipo}:: {m}"));
        }
    }
    Some(out.into_iter().collect())
}

pub fn archivo_de(raiz: &Path, nombre_crate: &str) -> PathBuf {
    raiz.join(CARPETA).join(format!("{nombre_crate}.txt"))
}

pub fn texto(nombre_crate: &str, lineas: &[String]) -> String {
    let mut s = format!("# Interfaz publica de {nombre_crate} (`cargo x api`). Cambiarla es un cambio de contrato: lo revisa el coordinador.\n");
    for l in lineas {
        s.push_str(l);
        s.push('\n');
    }
    s
}

/// Interfaz de cada crate con biblioteca del workspace, en paralelo.
pub fn todas(raiz: &Path, g: &crate::grafo::Grafo) -> Vec<(String, Vec<String>)> {
    let crates: Vec<&crate::grafo::Crate> = g.crates.values().collect();
    crate::archivos::en_paralelo(&crates, |c| interfaz(&raiz.join(&c.dir)).map(|a| (c.nombre.clone(), a))).into_iter().flatten().collect()
}

/// `cargo x api`: reescribe `api/<crate>.txt` y quita los de crates que ya no tienen biblioteca.
pub fn escribir(raiz: &Path) -> bool {
    let g = match crate::grafo::Grafo::leer(raiz) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("{e}");
            return false;
        }
    };
    let _ = std::fs::create_dir_all(raiz.join(CARPETA));
    let todas = todas(raiz, &g);
    let nombres: BTreeSet<String> = todas.iter().map(|(n, _)| format!("{n}.txt")).collect();
    for (n, a) in &todas {
        let p = archivo_de(raiz, n);
        let nuevo = texto(n, a);
        if std::fs::read_to_string(&p).ok().as_deref() != Some(nuevo.as_str()) {
            eprintln!("api/{n}.txt: {} lineas", a.len());
            if let Err(e) = std::fs::write(&p, nuevo) {
                eprintln!("{}: {e}", p.display());
                return false;
            }
        }
    }
    if let Ok(rd) = std::fs::read_dir(raiz.join(CARPETA)) {
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.ends_with(".txt") && !nombres.contains(&n) {
                eprintln!("api/{n}: el crate ya no tiene biblioteca; se borra");
                let _ = std::fs::remove_file(e.path());
            }
        }
    }
    true
}

/// Para `comprobar`: interfaces que no coinciden con lo guardado.
pub fn comprobar(raiz: &Path, g: &crate::grafo::Grafo) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for (n, a) in todas(raiz, g) {
        let p = archivo_de(raiz, &n);
        let Ok(guardado) = std::fs::read_to_string(&p) else {
            out.push((format!("{CARPETA}/{n}.txt"), "falta: `cargo x api` lo crea".to_string()));
            continue;
        };
        let (quitadas, anadidas) = diferencias(&guardado, &a);
        if quitadas.is_empty() && anadidas.is_empty() {
            continue;
        }
        let mut m = format!("la interfaz publica de {n} cambio sin actualizar el archivo (`cargo x api`; el cambio lo revisa el coordinador):");
        for q in quitadas.iter().take(5) {
            m.push_str(&format!("\n      - {q}"));
        }
        for a in anadidas.iter().take(5) {
            m.push_str(&format!("\n      + {a}"));
        }
        if quitadas.len() + anadidas.len() > 10 {
            m.push_str(&format!("\n      ... {} cambios en total", quitadas.len() + anadidas.len()));
        }
        out.push((format!("{CARPETA}/{n}.txt"), m));
    }
    out
}

/// Diferencias entre la interfaz guardada y la actual: (quitadas, anadidas).
pub fn diferencias(guardado: &str, actual: &[String]) -> (Vec<String>, Vec<String>) {
    let g: BTreeSet<&str> = guardado.lines().filter(|l| !l.starts_with('#') && !l.is_empty()).collect();
    let a: BTreeSet<&str> = actual.iter().map(String::as_str).collect();
    (g.difference(&a).map(|s| s.to_string()).collect(), a.difference(&g).map(|s| s.to_string()).collect())
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn crate_de_prueba(nombre: &str, archivos: &[(&str, &str)]) -> PathBuf {
        let d = std::env::temp_dir().join(format!("rsm-api-{nombre}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&d);
        for (r, t) in archivos {
            let p = d.join(r);
            std::fs::create_dir_all(p.parent().unwrap()).unwrap();
            std::fs::write(p, t).unwrap();
        }
        d
    }

    const LIB: &str = r#"
//! Documentacion.
pub mod publico;
mod privado;
#[cfg(test)]
mod tests;
pub use privado::{Reexportado, otra_fn as renombrada};

/// Doc.
pub fn suma(a: u32,
            b: u32) -> u32 { a + b }
pub(crate) fn interna() {}
fn privada() {}
pub const LIMITE: usize = 4 << 20;
pub struct Punto { pub x: f32, y: f32, pub(crate) z: f32 }
pub struct Envoltura(pub u8);
pub enum Forma { Circulo { r: f32 }, Cuadrado(f32), Nada = 3 }
pub trait Dibujar { fn dibujar(&self) -> u32; const N: usize; }
impl Punto {
    pub fn nuevo() -> Punto { Punto { x: 0.0, y: 0.0, z: 0.0 } }
    fn oculto(&self) {}
}
impl Dibujar for Punto { fn dibujar(&self) -> u32 { 1 } const N: usize = 1; }
impl Privado2 { pub fn no(&self) {} }
struct Privado2;
#[macro_export]
macro_rules! mi_macro { () => {} }
wire_enum! {
    pub enum Mensaje { Hola = 1 { v: u16 }, Adios = 2 {} }
}
"#;

    #[test]
    fn interfaz_de_un_crate() {
        let d = crate_de_prueba(
            "basico",
            &[
                ("src/lib.rs", LIB),
                ("src/publico.rs", "pub fn en_publico() {}\nfn no() {}\npub mod hondo { pub struct Hondo; }\n"),
                ("src/privado/mod.rs", "pub struct Reexportado { pub a: u8 }\npub fn otra_fn() -> u8 { 0 }\npub fn no_reexportada() {}\n"),
                ("src/tests.rs", "pub fn de_prueba() {}\n"),
            ],
        );
        let api = interfaz(&d).unwrap();
        let texto = api.join("\n");
        for esperado in [
            "fn suma(a: u32, b: u32) -> u32",
            "const LIMITE: usize",
            "struct Punto",
            "Punto.x: f32",
            "struct Envoltura(pub u8)",
            "enum Forma",
            "Forma::Circulo { r: f32 }",
            "Forma::Cuadrado(f32)",
            "Forma::Nada = 3",
            "trait Dibujar",
            "Dibujar: fn dibujar(&self) -> u32",
            "impl Punto",
            "Punto:: fn nuevo() -> Punto",
            "impl Dibujar for Punto",
            "macro mi_macro!",
            "enum Mensaje",
            "Mensaje::Hola = 1 { v: u16 }",
            "mod publico",
            "publico: fn en_publico()",
            "mod publico::hondo",
            "publico::hondo: struct Hondo",
            "privado: struct Reexportado",
            "privado: Reexportado.a: u8",
            "privado: fn otra_fn() -> u8",
            "use privado::{Reexportado, otra_fn as renombrada}",
        ] {
            assert!(api.iter().any(|l| l == esperado), "falta `{esperado}` en:\n{texto}");
        }
        for ausente in ["interna", "privada", "Punto.y", "Punto.z", "no_reexportada", "de_prueba", "Privado2", "oculto", "fn no()"] {
            assert!(!texto.contains(ausente), "sobra `{ausente}` en:\n{texto}");
        }
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn los_campos_tras_genericos_anidados_tambien_cuentan() {
        let campos = "pub a: Vec<Vec<u8>>, pub b: Option<Rc<Vec<(&'static str, Option<Rc<str>>)>>>, c: Option<Box<dyn Fn() -> Vec<u8>>>, pub d: u8, pub e: [u8; 1 << 4], pub f: u8";
        assert_eq!(
            partir_comas(campos),
            [
                "pub a: Vec<Vec<u8>>",
                "pub b: Option<Rc<Vec<(&'static str, Option<Rc<str>>)>>>",
                "c: Option<Box<dyn Fn() -> Vec<u8>>>",
                "pub d: u8",
                // `normalizar` junta el espacio de despues de `<`, tambien en un desplazamiento.
                "pub e: [u8; 1 <<4]",
                "pub f: u8",
            ]
        );
        assert_eq!(partir_comas("A = 1 << 2, B = 8 >> 1, C(Vec<Vec<u8>>), D"), ["A = 1 <<2", "B = 8>> 1", "C(Vec<Vec<u8>>)", "D"]);
    }

    #[test]
    fn formato_no_cambia_la_interfaz() {
        let a = crate_de_prueba("fmt1", &[("src/lib.rs", "pub fn f(a: u32, b: Vec<u8>,) -> Option<u8> { None }\n")]);
        let b = crate_de_prueba("fmt2", &[("src/lib.rs", "pub fn f(\n    a: u32,\n    b: Vec< u8 >,\n) -> Option<u8> {\n    None\n}\n")]);
        assert_eq!(interfaz(&a), interfaz(&b));
        let _ = std::fs::remove_dir_all(&a);
        let _ = std::fs::remove_dir_all(&b);
    }

    #[test]
    fn diferencias_y_texto() {
        let actual = vec!["fn a()".to_string(), "fn c()".to_string()];
        let guardado = texto("x", &["fn a()".to_string(), "fn b()".to_string()]);
        let (q, n) = diferencias(&guardado, &actual);
        assert_eq!((q, n), (vec!["fn b()".to_string()], vec!["fn c()".to_string()]));
        assert!(diferencias(&texto("x", &actual), &actual).0.is_empty());
    }

    #[test]
    fn sin_biblioteca_no_hay_interfaz() {
        let d = crate_de_prueba("bin", &[("src/main.rs", "fn main() {}\n")]);
        assert!(interfaz(&d).is_none());
        let _ = std::fs::remove_dir_all(&d);
    }

    #[test]
    fn crates_reales_tolerados() {
        // Todos los crates del workspace se leen sin panico y el protocolo expone sus mensajes.
        let raiz = crate::proceso::raiz();
        let g = crate::grafo::Grafo::leer(&raiz).unwrap();
        for c in g.crates.values() {
            let _ = interfaz(&raiz.join(&c.dir));
        }
        let p = interfaz(&raiz.join("crates/protocol")).unwrap();
        assert!(p.iter().any(|l| l == "msg: enum ToRenderer"), "{p:?}");
        assert!(p.iter().any(|l| l.starts_with("const PROTOCOL_VERSION")), "{p:?}");
    }
}
