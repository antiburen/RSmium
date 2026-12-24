//! `cargo x comprobar`: todas las comprobaciones locales y de CI en una orden.
//!
//! Recorre los archivos del repositorio una vez, en paralelo, y aplica a cada uno las reglas que
//! le tocan; despues mira manifiestos, `Cargo.lock`, fichas de crates, formato y clippy.

use crate::archivos::{self, Entrada};
use crate::grafo::{self, Grafo};
use crate::toml::{self, Valor};
use crate::{api, asignaciones, capas, confianza, confinamiento, guiones, proceso, protocolo, rust};
use std::collections::BTreeSet;
use std::path::Path;
use std::time::Instant;

/// Lineas a partir de las que un archivo merece partirse (aviso).
pub const LINEAS_MAXIMAS: usize = 2000;

/// Datos de terceros aprobados que contienen nombres de dominios de cualquier empresa.
const EXENTOS_PRIVACIDAD: &[&str] = &["crates/url/data/public_suffix_list.txt"];

pub const FORMATO_PENDIENTE: &str = "pruebas/formato-pendiente.txt";

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord)]
pub enum Gravedad {
    Error,
    Aviso,
}

#[derive(Debug, Clone, PartialEq, Eq, PartialOrd, Ord)]
pub struct Problema {
    pub gravedad: Gravedad,
    pub ruta: String,
    pub linea: usize,
    pub regla: &'static str,
    pub mensaje: String,
}

pub(crate) fn error(ruta: &str, linea: usize, regla: &'static str, mensaje: String) -> Problema {
    Problema { gravedad: Gravedad::Error, ruta: ruta.to_string(), linea, regla, mensaje }
}

pub(crate) fn aviso(ruta: &str, linea: usize, regla: &'static str, mensaje: String) -> Problema {
    Problema { gravedad: Gravedad::Aviso, ruta: ruta.to_string(), linea, regla, mensaje }
}

// ------------------------------------------------------------------ privacidad

/// Palabras que no pueden aparecer en archivos versionados (se arman aqui para no contenerlas).
fn palabras_vetadas() -> [String; 2] {
    [["cla", "ude"].concat(), ["anthro", "pic"].concat()]
}

fn es_frontera(c: Option<u8>) -> bool {
    c.is_none_or(|c| !(c.is_ascii_alphanumeric() || c == b'_'))
}

/// Dominios de documentacion y pruebas (RFC 2606, RFC 6761 y los equivalentes en espanol).
fn dominio_de_ejemplo(d: &str) -> bool {
    let d = d.to_ascii_lowercase();
    let etiquetas: Vec<&str> = d.split('.').collect();
    let tld = etiquetas.last().copied().unwrap_or("");
    let segundo = if etiquetas.len() >= 2 { etiquetas[etiquetas.len() - 2] } else { "" };
    matches!(tld, "example" | "test" | "invalid" | "localhost" | "local")
        || matches!(segundo, "example" | "ejemplo")
        || (etiquetas.len() == 2 && segundo.len() == 1)
}

/// Busca datos privados en una linea: rutas de carpetas de usuario, correos y nombres vetados.
pub fn privacidad_linea(l: &str, vetadas: &[String]) -> Vec<String> {
    let mut out = Vec::new();
    let b = l.as_bytes();
    let bajo = l.to_ascii_lowercase();
    let bb = bajo.as_bytes();
    // Rutas de usuario de Windows: unidad, dos puntos, `Users` y un nombre (con cualquier barra).
    for (i, _) in bajo.match_indices("users") {
        if i >= 3
            && bb[i - 2] == b':'
            && bb[i - 3].is_ascii_alphabetic()
            && matches!(bb[i - 1], b'\\' | b'/')
            && matches!(bb.get(i + 5), Some(b'\\' | b'/'))
            && es_frontera(bb.get(i.wrapping_sub(4)).copied().filter(|_| i >= 4))
        {
            out.push("ruta de una carpeta de usuario de Windows".to_string());
        }
    }
    // Carpetas personales de Linux y macOS (`home` o `Users` y un nombre) al principio de una ruta.
    for pref in ["/home/", "/users/"] {
        for (i, _) in bajo.match_indices(pref) {
            let antes = if i == 0 { None } else { Some(bb[i - 1]) };
            let abre = antes.is_none_or(|c| matches!(c, b' ' | b'"' | b'\'' | b'`' | b'=' | b'(' | b',' | b'\t' | b'~'));
            let nombre = bb.get(i + pref.len()).is_some_and(|c| c.is_ascii_alphanumeric());
            if abre && nombre {
                out.push("ruta de una carpeta de usuario".to_string());
            }
        }
    }
    // Correos.
    for (i, _) in l.match_indices('@') {
        let local = l[..i].bytes().rev().take_while(|c| c.is_ascii_alphanumeric() || b"._%+-".contains(c)).count();
        let dominio: String = l[i + 1..].chars().take_while(|c| c.is_ascii_alphanumeric() || *c == '.' || *c == '-').collect();
        let dominio = dominio.trim_end_matches('.');
        let tld = dominio.rsplit('.').next().unwrap_or("");
        if local == 0 || !dominio.contains('.') || tld.len() < 2 || !tld.bytes().all(|c| c.is_ascii_alphabetic()) {
            continue;
        }
        if !dominio_de_ejemplo(dominio) {
            out.push(format!("direccion de correo ({}@{dominio})", &l[i - local..i]));
        }
    }
    for v in vetadas {
        for (i, _) in bajo.match_indices(v.as_str()) {
            if es_frontera(if i == 0 { None } else { Some(b[i - 1]) }) {
                out.push("nombre de una herramienta de desarrollo que no debe quedar en el repositorio".to_string());
            }
        }
    }
    // Claves privadas y fichas de acceso.
    if l.contains("-----BEGIN") && l.contains(&[" PRIVATE", " KEY-----"].concat()) {
        out.push("clave privada".to_string());
    }
    for p in [["gh", "p_"].concat(), ["github", "_pat_"].concat()] {
        if let Some(i) = l.find(&p)
            && l[i + p.len()..].chars().take_while(|c| c.is_ascii_alphanumeric()).count() >= 20
        {
            out.push("ficha de acceso".to_string());
        }
    }
    out
}

// ------------------------------------------------------------------ por archivo

pub fn es_generado(texto: &str) -> bool {
    texto.lines().take(15).any(|l| {
        let l = l.to_lowercase();
        l.contains("no editar a mano") || l.contains("@generated") || l.contains("generado automaticamente")
    })
}

fn es_dato(rel: &str) -> bool {
    rel.contains("/data/") || rel.contains("/tests/cases/")
}

/// Un guion interno que lee `arguments[n]` sin mirar cuantos argumentos llegaron: el que falte
/// saldria de `Object.prototype`, que es de la pagina. Vale la linea que antes compara la
/// longitud con algo que cubra ese indice.
pub fn argumentos_sin_mirar(linea: &str) -> bool {
    const LECTURA: &str = "arguments[";
    if linea.trim_start().starts_with("//") {
        return false;
    }
    linea.match_indices(LECTURA).any(|(p, _)| {
        let antes = &linea[..p];
        match linea[p + LECTURA.len()..].split(']').next().unwrap_or("").trim().parse::<usize>() {
            // Un indice calculado: en un bucle hasta la longitud.
            Err(_) => !antes.contains(".length"),
            Ok(n) => !(n == 0 && (antes.contains("length ?") || antes.contains("len ?")) || compara_por_encima(antes, n)),
        }
    })
}

/// La linea compara algo con `> m`, siendo `m >= n`, o con `>= m`, siendo `m > n`.
fn compara_por_encima(s: &str, n: usize) -> bool {
    s.match_indices('>').filter(|(p, _)| !s[..*p].ends_with('=')).any(|(p, _)| {
        let resto = &s[p + 1..];
        let (minimo, resto) = resto.strip_prefix('=').map_or((n, resto), |r| (n + 1, r));
        let cifras: String = resto.trim_start().chars().take_while(char::is_ascii_digit).collect();
        cifras.parse::<usize>().is_ok_and(|m| m >= minimo)
    })
}

/// Comprobaciones de un archivo ya leido.
/// `paquetes`: carpetas de los paquetes del repositorio (para saber a cual pertenece el archivo).
pub fn comprobar_archivo(rel: &str, bytes: &[u8], vetadas: &[String], paquetes: &BTreeSet<String>) -> Vec<Problema> {
    let mut out = Vec::new();
    if bytes.iter().take(8000).any(|&c| c == 0) {
        return out;
    }
    let texto = String::from_utf8_lossy(bytes);
    if !EXENTOS_PRIVACIDAD.contains(&rel) {
        for (i, l) in texto.lines().enumerate() {
            for m in privacidad_linea(l, vetadas) {
                out.push(error(rel, i + 1, "privacidad", m));
            }
        }
    }
    // Sin distinguir mayusculas: en NTFS `a.RS` es el `a.rs` de `mod a;`.
    let ext = confinamiento::extension(rel);
    let ext = ext.as_str();
    if matches!(ext, "rs" | "js" | "md" | "toml" | "yml" | "py") && !es_dato(rel) {
        let n = texto.lines().count();
        if n > LINEAS_MAXIMAS && !es_generado(&texto) {
            out.push(aviso(rel, 1, "tamano", format!("{n} lineas (mas de {LINEAS_MAXIMAS}): conviene partirlo")));
        }
    }
    for (i, l) in texto.lines().take(5).enumerate() {
        if let Some(r) = l.split("SPDX-License-Identifier:").nth(1)
            && r.trim().trim_end_matches("*/").trim() != "GPL-3.0-only"
        {
            out.push(error(rel, i + 1, "licencia", format!("licencia distinta de la del proyecto: {}", r.trim())));
        }
    }
    // Los guiones internos van en `.js` o dentro de cadenas de Rust.
    if matches!(ext, "rs" | "js") && rel.starts_with("crates/") && rel.contains("/src/") && !rel.starts_with("crates/xtask/") {
        for (i, _) in texto.lines().enumerate().filter(|(_, l)| argumentos_sin_mirar(l)) {
            let m = "`arguments[n]` sin mirar antes la longitud: el que falte saldria de `Object.prototype`";
            out.push(error(rel, i + 1, "argumentos", m.into()));
        }
    }
    if ext == "md" {
        out.extend(confinamiento::comprobar_md(rel, &texto, paquetes));
    }
    if rel.starts_with(".github/") && matches!(ext, "yml" | "yaml" | "ps1" | "sh" | "cmd" | "bat") {
        out.extend(confinamiento::comprobar_ci(rel, &texto));
    }
    if ext == "rs" {
        let codigo = rust::solo_codigo(&texto);
        out.extend(confinamiento::comprobar_rs(rel, &texto, &codigo, paquetes));
        out.extend(confianza::comprobar(rel, &codigo).into_iter().map(|(l, m)| error(rel, l, "confianza", m)));
        if codigo.contains("wire_enum!") || codigo.contains("wire_unit_enum!") {
            for (l, m) in protocolo::comprobar(&texto) {
                out.push(error(rel, l, "protocolo", m));
            }
        }
    }
    out
}

// ------------------------------------------------------------------ avisos de terceros

const REGLAS: &str = "docs/RULES.md";
/// Avisos de terceros que acompanan al ejecutable (`package-release.ps1` los mete en el zip).
const AVISOS: &str = "THIRD-PARTY-NOTICES.txt";

/// Archivos de datos de terceros que nombra la regla 1: las rutas `crates/...` entre acentos
/// graves, con un grupo `{a,b}` desplegado. Un comodin `*` se queda como esta.
fn rutas_de_la_regla_1(reglas: &str) -> Vec<String> {
    let regla = reglas.lines().skip_while(|l| !l.starts_with("1. ")).take_while(|l| !l.starts_with("2. "));
    let mut out = Vec::new();
    for l in regla {
        for ruta in l.split('`').skip(1).step_by(2).filter(|t| t.starts_with("crates/")) {
            match ruta.split_once('{').and_then(|(antes, resto)| resto.split_once('}').map(|(grupo, despues)| (antes, grupo, despues))) {
                Some((antes, grupo, despues)) => out.extend(grupo.split(',').map(|g| format!("{antes}{g}{despues}"))),
                None => out.push(ruta.to_string()),
            }
        }
    }
    out
}

/// Cada archivo de las excepciones de la regla 1 tiene que figurar en los avisos, escrito igual.
pub fn comprobar_avisos(reglas: &str, avisos: &str) -> Vec<Problema> {
    let rutas = rutas_de_la_regla_1(reglas);
    if rutas.is_empty() {
        // Si la regla cambia de forma, que no deje de comprobarse en silencio.
        return vec![error(REGLAS, 0, "avisos", "no se encuentran los archivos de las excepciones de la regla 1".into())];
    }
    rutas.iter().filter(|r| !avisos.contains(r.as_str())).map(|r| error(AVISOS, 0, "avisos", format!("falta {r}, una excepcion de la regla 1"))).collect()
}

// ------------------------------------------------------------------ manifiestos

/// Dependencias que no son por ruta, tablas `patch`/`replace`, crates que se saltan los lints del workspace y macros
/// procedurales.
pub fn comprobar_manifiesto(rel: &str, texto: &str) -> Vec<Problema> {
    let mut out = Vec::new();
    let e = toml::leer(texto);
    for d in grafo::dependencias(&e) {
        let ruta = d.campo("path").is_some();
        let ws = d.campo("workspace") == Some(&Valor::Bool(true));
        let externa = ["git", "registry", "registry-index", "branch", "tag", "rev"].iter().any(|k| d.campo(k).is_some());
        if externa || (!ruta && !ws) {
            out.push(error(rel, d.linea, "dependencias", format!("`{}` no es una dependencia por ruta (RULES, regla 1)", d.alias)));
        }
    }
    for x in &e {
        if x.tabla.first().is_some_and(|t| t == "patch" || t == "replace") {
            out.push(error(rel, x.linea, "dependencias", "tablas [patch] o [replace]: solo se admiten dependencias internas".into()));
        }
    }
    out.extend(confinamiento::comprobar_manifiesto(rel, texto, &e));
    out
}

pub fn comprobar_lock(texto: &str) -> Vec<Problema> {
    texto
        .lines()
        .enumerate()
        .filter(|(_, l)| l.starts_with("source = ") || l.starts_with("checksum = "))
        .map(|(i, l)| error("Cargo.lock", i + 1, "dependencias", format!("fuente externa en Cargo.lock: {l}")))
        .collect()
}

// ------------------------------------------------------------------ formato

/// Archivos de entrada de cada paquete para rustfmt (rustfmt sigue sus `mod`).
fn entradas_de_rustfmt(raiz: &Path, dir: &str) -> Vec<String> {
    let mut v = Vec::new();
    let base = raiz.join(dir);
    for f in ["src/lib.rs", "src/main.rs", "build.rs"] {
        if base.join(f).is_file() {
            v.push(format!("{dir}/{f}"));
        }
    }
    for sub in ["src/bin", "tests", "examples", "benches"] {
        let Ok(rd) = std::fs::read_dir(base.join(sub)) else { continue };
        for e in rd.flatten() {
            let n = e.file_name().to_string_lossy().to_string();
            if n.ends_with(".rs") {
                v.push(format!("{dir}/{sub}/{n}"));
            } else if e.path().join("main.rs").is_file() {
                v.push(format!("{dir}/{sub}/{n}/main.rs"));
            }
        }
    }
    v.sort();
    v
}

/// Archivos que rustfmt cambiaria, rutas relativas a la raiz.
pub fn sin_formato(raiz: &Path, g: &Grafo) -> Result<BTreeSet<String>, String> {
    let paquetes: Vec<&grafo::Crate> = g.crates.values().collect();
    let res = archivos::en_paralelo(&paquetes, |c| {
        let entradas = entradas_de_rustfmt(raiz, &c.dir);
        if entradas.is_empty() {
            return Ok(Vec::new());
        }
        let mut cmd = proceso::programa("rustfmt");
        cmd.current_dir(raiz).args(["--check", "-l", "--edition", "2024"]).args(&entradas);
        let (_, salida) = proceso::capturar(&mut cmd);
        if salida.contains("no se pudo ejecutar") {
            return Err(salida);
        }
        if salida.contains("error[") || salida.lines().any(|l| l.starts_with("error:")) {
            return Err(format!("rustfmt en {}: {}", c.dir, salida.lines().take(5).collect::<Vec<_>>().join(" | ")));
        }
        Ok(salida.lines().map(|l| proceso::relativa(raiz, l)).filter(|l| l.ends_with(".rs")).collect())
    });
    let mut out = BTreeSet::new();
    for r in res {
        out.extend(r?);
    }
    Ok(out)
}

pub fn leer_lista(texto: &str) -> BTreeSet<String> {
    texto.lines().map(|l| l.split('#').next().unwrap_or("").trim()).filter(|l| !l.is_empty()).map(str::to_string).collect()
}

/// Compara con la lista de pendientes: solo puede encoger.
pub fn comprobar_formato(raiz: &Path, sin: &BTreeSet<String>, pendientes: &BTreeSet<String>) -> Vec<Problema> {
    let mut out = Vec::new();
    for f in sin.difference(pendientes) {
        out.push(error(f, 1, "formato", "sin formato: `cargo fmt` (o `rustfmt --edition 2024` sobre el archivo)".into()));
    }
    for f in pendientes.difference(sin) {
        if raiz.join(f).is_file() {
            out.push(aviso(FORMATO_PENDIENTE, 1, "formato", format!("{f} ya tiene formato: quitalo de la lista (`cargo x formato-pendiente`)")));
        } else {
            out.push(aviso(FORMATO_PENDIENTE, 1, "formato", format!("{f} ya no existe: quitalo de la lista (`cargo x formato-pendiente`)")));
        }
    }
    out
}

// ------------------------------------------------------------------ orden

pub struct Opciones {
    pub formato: bool,
    pub clippy: bool,
}

pub fn ejecutar(raiz: &Path, op: &Opciones) -> bool {
    let t0 = Instant::now();
    let mut problemas = Vec::new();
    let mut ok_cargo = true;

    let t = Instant::now();
    let (lista, omitidos) = archivos::recorrer_todo(raiz);
    let vetadas = palabras_vetadas();
    let paquetes = confinamiento::paquetes(&lista);
    let por_archivo = archivos::en_paralelo(&lista, |e: &Entrada| match std::fs::read(&e.ruta) {
        Ok(b) => comprobar_archivo(&e.rel, &b, &vetadas, &paquetes),
        Err(err) => vec![error(&e.rel, 0, "lectura", err.to_string())],
    });
    problemas.extend(por_archivo.into_iter().flatten());
    let codigo: Vec<(String, String)> =
        lista.iter().filter(|e| asignaciones::se_revisa(&e.rel)).filter_map(|e| Some((e.rel.clone(), std::fs::read_to_string(&e.ruta).ok()?))).collect();
    problemas.extend(asignaciones::comprobar(&codigo, &std::fs::read_to_string(raiz.join(asignaciones::LISTA)).unwrap_or_default()));
    let pruebas: Vec<(String, String)> = lista
        .iter()
        .filter(|e| e.rel.contains("/tests/") && e.rel.ends_with(".rs"))
        .filter_map(|e| Some((e.rel.clone(), std::fs::read_to_string(&e.ruta).ok()?)))
        .collect();
    problemas.extend(guiones::comprobar(&codigo, &pruebas, &std::fs::read_to_string(raiz.join(guiones::LISTA)).unwrap_or_default()));
    match (std::fs::read_to_string(raiz.join(REGLAS)), std::fs::read_to_string(raiz.join(AVISOS))) {
        (Ok(reglas), Ok(avisos)) => problemas.extend(comprobar_avisos(&reglas, &avisos)),
        (Err(e), _) => problemas.push(error(REGLAS, 0, "avisos", e.to_string())),
        (_, Err(e)) => problemas.push(error(AVISOS, 0, "avisos", e.to_string())),
    }
    for e in lista.iter().filter(|e| e.rel.rsplit('/').next().is_some_and(|n| n.eq_ignore_ascii_case("Cargo.toml"))) {
        if let Ok(t) = std::fs::read_to_string(&e.ruta) {
            problemas.extend(comprobar_manifiesto(&e.rel, &t));
        }
    }
    if let Ok(t) = std::fs::read_to_string(raiz.join("Cargo.lock")) {
        problemas.extend(comprobar_lock(&t));
    }
    // La configuracion de Cargo, se versione o no (podria bajar los lints a todo el workspace).
    let mut configs: BTreeSet<String> =
        lista.iter().filter(|e| e.rel.ends_with(".cargo/config.toml") || e.rel.ends_with(".cargo/config")).map(|e| e.rel.clone()).collect();
    configs.extend([".cargo/config.toml", ".cargo/config"].iter().filter(|r| raiz.join(r).is_file()).map(|r| r.to_string()));
    for rel in configs {
        if let Ok(t) = std::fs::read_to_string(raiz.join(&rel)) {
            problemas.extend(confinamiento::comprobar_config_cargo(&rel, &t));
        }
    }
    let g = match Grafo::leer(raiz) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("{e}");
            return false;
        }
    };
    problemas.extend(confinamiento::comprobar_workspace(raiz, &g, &lista, &paquetes));
    problemas.extend(confinamiento::comprobar_disco(raiz, &g, &lista, &omitidos));
    let t_api = Instant::now();
    for (ruta, m) in api::comprobar(raiz, &g) {
        problemas.push(error(&ruta, 0, "api", m));
    }
    eprintln!("comprobar: interfaces publicas en {:.2} s", t_api.elapsed().as_secs_f64());
    // Capas y presupuestos de lineas.
    match std::fs::read_to_string(raiz.join(capas::ARCHIVO)).map_err(|e| e.to_string()).and_then(|t| capas::leer(&t)) {
        Ok(d) => {
            let prob =
                |(err, linea, m): capas::Problema, regla| if err { error(capas::ARCHIVO, linea, regla, m) } else { aviso(capas::ARCHIVO, linea, regla, m) };
            problemas.extend(capas::comprobar_capas(&d, &g).into_iter().map(|p| prob(p, "capas")));
            let (por_crate, por_modulo) = capas::medir(raiz, &g);
            problemas.extend(capas::comprobar_lineas(&d, &por_crate, &por_modulo, &capas::hoy()).into_iter().map(|p| prob(p, "lineas")));
            let medida = proceso::datos_locales(raiz).join("lineas.txt");
            let anterior = capas::leer_medida(&std::fs::read_to_string(&medida).unwrap_or_default());
            eprint!("{}", capas::ranking(&por_crate, &anterior, 8));
            let _ = std::fs::create_dir_all(proceso::datos_locales(raiz));
            let _ = std::fs::write(&medida, capas::escribir_medida(&por_crate));
        }
        Err(e) => problemas.push(error(capas::ARCHIVO, 0, "capas", e)),
    }
    for c in g.crates.values() {
        if !raiz.join(&c.dir).join("README.md").is_file() {
            problemas.push(aviso(&format!("{}/README.md", c.dir), 0, "ficha", format!("{} no tiene ficha (README.md)", c.nombre)));
        }
    }
    eprintln!("comprobar: {} archivos revisados en {:.2} s", lista.len(), t.elapsed().as_secs_f64());

    if op.formato {
        let t = Instant::now();
        match sin_formato(raiz, &g) {
            Ok(sin) => {
                let pendientes = leer_lista(&std::fs::read_to_string(raiz.join(FORMATO_PENDIENTE)).unwrap_or_default());
                problemas.extend(comprobar_formato(raiz, &sin, &pendientes));
            }
            Err(e) => problemas.push(error("", 0, "formato", e)),
        }
        eprintln!("comprobar: formato en {:.2} s", t.elapsed().as_secs_f64());
    }

    problemas.sort();
    problemas.dedup();
    let errores = problemas.iter().filter(|p| p.gravedad == Gravedad::Error).count();
    for p in &problemas {
        let g = if p.gravedad == Gravedad::Error { "error" } else { "aviso" };
        let donde = if p.linea > 0 { format!("{}:{}", p.ruta, p.linea) } else { p.ruta.clone() };
        println!("{donde}: {g}[{}] {}", p.regla, p.mensaje);
    }

    if op.clippy {
        let mut c = proceso::cargo(raiz);
        c.args(["clippy", "--workspace", "--all-targets", "--locked", "-q", "--", "-D", "warnings"]);
        ok_cargo &= proceso::ejecutar("clippy", &mut c).0;
    }
    let ok = errores == 0 && ok_cargo;
    eprintln!(
        "comprobar: {} en {:.1} s ({errores} error(es), {} aviso(s){})",
        if ok { "bien" } else { "FALLO" },
        t0.elapsed().as_secs_f64(),
        problemas.len() - errores,
        if ok_cargo { "" } else { ", clippy falla" }
    );
    ok
}

/// `cargo x formato-pendiente`: quita de la lista lo que ya tiene formato. Con `--crear`, la
/// rehace con todo lo que no lo tiene (solo para empezar; `vigilar-pruebas` senala lo que se anade).
pub fn formato_pendiente(raiz: &Path, crear: bool) -> bool {
    let g = match Grafo::leer(raiz) {
        Ok(g) => g,
        Err(e) => {
            eprintln!("{e}");
            return false;
        }
    };
    let sin = match sin_formato(raiz, &g) {
        Ok(s) => s,
        Err(e) => {
            eprintln!("{e}");
            return false;
        }
    };
    let ruta = raiz.join(FORMATO_PENDIENTE);
    let antes = leer_lista(&std::fs::read_to_string(&ruta).unwrap_or_default());
    let nueva: BTreeSet<String> = if crear { sin.clone() } else { antes.intersection(&sin).cloned().collect() };
    let cabecera = "# Archivos anteriores a la comprobacion de formato. La lista solo encoge: un archivo que se\n# formatea (`rustfmt --edition 2024 <archivo>`) sale de ella con `cargo x formato-pendiente`.\n";
    let texto = format!("{cabecera}{}", nueva.iter().map(|f| format!("{f}\n")).collect::<String>());
    if let Err(e) = std::fs::write(&ruta, texto) {
        eprintln!("{FORMATO_PENDIENTE}: {e}");
        return false;
    }
    eprintln!("{FORMATO_PENDIENTE}: {} archivos (antes {})", nueva.len(), antes.len());
    true
}

#[cfg(test)]
mod pruebas {
    use super::*;

    fn v() -> [String; 2] {
        palabras_vetadas()
    }

    #[test]
    fn rutas_de_usuario() {
        let win = format!("ver {}:{}Users{}alguien{}x", "C", '\\', '\\', '\\');
        assert_eq!(privacidad_linea(&win, &v()).len(), 1);
        let win2 = format!("\"{}:/users/alguien/x\"", "d");
        assert_eq!(privacidad_linea(&win2, &v()).len(), 1);
        let home = format!("cd {}home/alguien/x", '/');
        assert_eq!(privacidad_linea(&home, &v()).len(), 1);
        // No son rutas de usuario.
        for l in ["salvo Everyone/Users/logon y SIDs", "grupo Users", "https://example.test/home/x", "a/users/b"] {
            assert!(privacidad_linea(l, &v()).is_empty(), "{l}");
        }
    }

    #[test]
    fn correos() {
        let real = format!("contacto: alguien{}correo.es", '@');
        assert_eq!(privacidad_linea(&real, &v()).len(), 1);
        for l in [
            "ana@example.org",
            "a@b.es",
            "pw@a.com",
            "p@publico.example",
            "usuario42@ejemplo.com",
            "x@sub.example.com",
            "user:pw@host.test",
            "@scope/pkg",
            "n @ 1..=5",
            "x@y",
        ] {
            assert!(privacidad_linea(l, &v()).is_empty(), "{l}");
        }
    }

    #[test]
    fn nombres_vetados_y_secretos() {
        let l = format!("Generado con {}", v()[0]);
        assert_eq!(privacidad_linea(&l, &v()).len(), 1);
        let l = format!("{}.com", v()[1].to_uppercase());
        assert_eq!(privacidad_linea(&l, &v()).len(), 1);
        let k = format!("-----BEGIN RSA{}{}", " PRIVATE", " KEY-----");
        assert_eq!(privacidad_linea(&k, &v()).len(), 1);
        let t = format!("token = {}p_{}", "gh", "a".repeat(30));
        assert_eq!(privacidad_linea(&t, &v()).len(), 1);
        assert!(privacidad_linea("-----BEGIN CERTIFICATE-----", &v()).is_empty());
    }

    /// Paquetes de las pruebas: los de la lista, uno anidado en arch y algunos normales.
    fn paq() -> BTreeSet<String> {
        ["crates/sys", "crates/arch", "crates/arch/x", "crates/x", "crates/system", "crates/arch2", "crates/jit-mem", "crates/codecs", "crates/protocol"]
            .iter()
            .map(|s| s.to_string())
            .collect()
    }

    #[test]
    fn unsafe_fuera_de_sys() {
        let p = comprobar_archivo("crates/x/src/a.rs", b"// unsafe no\nlet s = \"unsafe\";\nunsafe { f() }\n#![allow(unsafe_code)]\n", &v(), &paq());
        assert_eq!(p.iter().map(|p| (p.regla, p.linea)).collect::<Vec<_>>(), [("unsafe", 3), ("unsafe", 4)]);
        assert!(comprobar_archivo("crates/sys/src/a.rs", b"unsafe { f() }", &v(), &paq()).is_empty());
        assert!(comprobar_archivo("crates/x/src/a.rs", b"#![deny(unsafe_code)]\n#![forbid(unsafe_code)]", &v(), &paq()).is_empty());
    }

    #[test]
    fn unsafe_solo_en_la_lista() {
        let u = b"unsafe { f() }\n#![allow(unsafe_code)]\n";
        for rel in ["crates/sys/src/a.rs", "crates/arch/src/a.rs", "crates/arch/tests/b.rs"] {
            assert!(comprobar_archivo(rel, u, &v(), &paq()).is_empty(), "{rel}");
        }
        // Ni prefijos parecidos, ni un paquete anidado en uno de la lista, ni el crate del JIT antes de que se anada a
        // la lista, ni fuera de crates/.
        for rel in [
            "crates/system/src/a.rs",
            "crates/arch2/src/a.rs",
            "crates/arch/x/src/a.rs",
            "crates/jit-mem/src/a.rs",
            "crates/codecs/src/arch/a.rs",
            "tools/a.rs",
            "sys/a.rs",
        ] {
            let p = comprobar_archivo(rel, u, &v(), &paq());
            assert_eq!(p.iter().map(|p| (p.regla, p.linea)).collect::<Vec<_>>(), [("unsafe", 1), ("unsafe", 2)], "{rel}");
            assert!(p[0].mensaje.contains("crates/sys, crates/arch"), "{}", p[0].mensaje);
        }
        for c in confinamiento::CRATES_UNSAFE {
            assert!(c.dir.starts_with("crates/") && !c.dir.ends_with('/') && !c.motivo.is_empty(), "{}", c.dir);
        }
    }

    #[test]
    fn repositorio_sin_unsafe_fuera_de_la_lista() {
        // Cada crate de la lista existe, tiene codigo, no hereda los lints del workspace (que prohiben `unsafe`) y es
        // el unico sitio del repositorio con `unsafe`; el workspace lo prohibe con `forbid` y todo lo que Cargo puede
        // compilar es un miembro revisado.
        let raiz = proceso::raiz();
        let lista = archivos::recorrer(&raiz);
        let paq = confinamiento::paquetes(&lista);
        for c in confinamiento::CRATES_UNSAFE {
            let m = std::fs::read_to_string(raiz.join(c.dir).join("Cargo.toml")).expect(c.dir);
            assert!(!toml::leer(&m).iter().any(|x| x.tabla == ["lints"] && x.clave == ["workspace"]), "{}", c.dir);
            let n = lista.iter().filter(|e| e.rel.ends_with(".rs") && confinamiento::crate_unsafe_de(&e.rel, &paq).is_some_and(|x| x.dir == c.dir)).count();
            assert!(n > 0, "{} sin archivos .rs", c.dir);
        }
        let ws = std::fs::read_to_string(raiz.join("Cargo.toml")).unwrap();
        assert!(comprobar_manifiesto("Cargo.toml", &ws).is_empty());
        let config = std::fs::read_to_string(raiz.join(".cargo/config.toml")).unwrap();
        assert!(confinamiento::comprobar_config_cargo(".cargo/config.toml", &config).is_empty());
        let g = Grafo::leer(&raiz).unwrap();
        let w = confinamiento::comprobar_workspace(&raiz, &g, &lista, &paq);
        assert!(w.is_empty(), "{w:#?}");
        let vet = palabras_vetadas();
        let fuera: Vec<Problema> = archivos::en_paralelo(&lista, |e| comprobar_archivo(&e.rel, &std::fs::read(&e.ruta).unwrap_or_default(), &vet, &paq))
            .into_iter()
            .flatten()
            .filter(|p| p.regla == "unsafe")
            .collect();
        assert!(fuera.is_empty(), "{fuera:#?}");
    }
    #[test]
    fn tamano_y_generados() {
        let grande = "x\n".repeat(LINEAS_MAXIMAS + 1);
        let p = comprobar_archivo("crates/x/src/a.rs", grande.as_bytes(), &v(), &paq());
        assert_eq!(p.len(), 1);
        assert_eq!((p[0].gravedad, p[0].regla), (Gravedad::Aviso, "tamano"));
        let generado = format!("// Tablas generadas por tools/x. No editar a mano.\n{grande}");
        assert!(comprobar_archivo("crates/x/src/a.rs", generado.as_bytes(), &v(), &paq()).is_empty());
        assert!(comprobar_archivo("crates/x/data/a.txt", grande.as_bytes(), &v(), &paq()).is_empty());
        // Binarios: no se miran.
        let mut bin = vec![0u8; 10];
        bin.extend(v()[0].as_bytes());
        assert!(comprobar_archivo("crates/x/tests/data/a.bin", &bin, &v(), &paq()).is_empty());
    }

    #[test]
    fn avisos_de_terceros() {
        let reglas = "1. **Nada.** Salvo:\n   - `crates/a/{x,y}_t.rs` y `crates/b/t*.rs`, de `std`.\n2. Otra: `crates/c.rs`.\n";
        assert_eq!(rutas_de_la_regla_1(reglas), ["crates/a/x_t.rs", "crates/a/y_t.rs", "crates/b/t*.rs"]);
        assert!(comprobar_avisos(reglas, "crates/a/x_t.rs, crates/a/y_t.rs y crates/b/t*.rs").is_empty());
        let falta = comprobar_avisos(reglas, "crates/a/x_t.rs crates/b/t*.rs");
        assert_eq!(falta.len(), 1);
        assert!(falta[0].mensaje.contains("crates/a/y_t.rs"), "{}", falta[0].mensaje);
        // Sin rutas que mirar, error: la comprobacion no se apaga sola.
        assert_eq!(comprobar_avisos("sin reglas", "")[0].regla, "avisos");
    }

    #[test]
    fn repositorio_con_sus_avisos() {
        let raiz = proceso::raiz();
        let leer = |r: &str| std::fs::read_to_string(raiz.join(r)).expect(r);
        let reglas = leer(REGLAS);
        assert!(rutas_de_la_regla_1(&reglas).len() >= 10);
        let p = comprobar_avisos(&reglas, &leer(AVISOS));
        assert!(p.is_empty(), "{p:#?}");
    }

    #[test]
    fn licencias() {
        assert!(comprobar_archivo("a.rs", b"// SPDX-License-Identifier: GPL-3.0-only\n", &v(), &paq()).is_empty());
        assert_eq!(comprobar_archivo("a.rs", b"// SPDX-License-Identifier: MIT\n", &v(), &paq())[0].regla, "licencia");
    }

    #[test]
    fn protocolo_en_archivos() {
        let t = "wire_enum! {\n    pub enum A {\n        X = 1 {},\n        Y = 1 {},\n    }\n}\n";
        let p = comprobar_archivo("crates/protocol/src/x.rs", t.as_bytes(), &v(), &paq());
        assert_eq!(p.iter().map(|p| (p.regla, p.linea)).collect::<Vec<_>>(), [("protocolo", 4)]);
    }

    #[test]
    fn manifiestos() {
        let bueno = "[package]\nname = \"a\"\nedition.workspace = true\n[dependencies]\nrsm-b.workspace = true\nrsm-c = { path = \"../c\" }\n[lints]\nworkspace = true\n";
        assert!(comprobar_manifiesto("crates/a/Cargo.toml", bueno).is_empty());
        let malo = "[package]\nname = \"a\"\n[dependencies]\nserde = \"1\"\nx = { git = \"https://example.test/x\" }\n[dependencies.y]\nversion = \"2\"\n[patch.crates-io]\nz = { path = \"z\" }\n";
        let p = comprobar_manifiesto("crates/a/Cargo.toml", malo);
        let reglas: Vec<_> = p.iter().map(|p| (p.regla, p.linea)).collect();
        assert_eq!(reglas, [("dependencias", 4), ("dependencias", 5), ("dependencias", 7), ("dependencias", 9), ("edicion", 1), ("lints", 1)]);
        // Los ganchos de prueba solo se activan desde las pruebas.
        let pruebas = |resto: &str| comprobar_manifiesto("crates/a/Cargo.toml", &format!("{bueno}{resto}")).iter().map(|p| p.regla).collect::<Vec<_>>();
        assert!(pruebas("[features]\npruebas = [\"rsm-b/pruebas\"]\n[dev-dependencies]\nrsm-d = { path = \"../d\", features = [\"pruebas\"] }\n").is_empty());
        assert_eq!(pruebas("[features]\ndefault = [\"pruebas\"]\n"), ["pruebas"]);
        assert_eq!(pruebas("[features]\nx = [\"rsm-b/pruebas\"]\n"), ["pruebas"]);
        assert_eq!(pruebas("[dependencies.rsm-d]\npath = \"../d\"\nfeatures = [\"pruebas\"]\n"), ["pruebas"]);
        assert_eq!(pruebas("[target.'cfg(windows)'.dependencies]\nrsm-d = { path = \"../d\", features = [\"pruebas\"] }\n"), ["pruebas"]);
        // El crate de unsafe tiene sus propios lints.
        let e = "\nedition.workspace = true\n";
        assert!(comprobar_manifiesto("crates/sys/Cargo.toml", &format!("[package]\nname = \"rsm-sys\"{e}")).is_empty());
        assert!(comprobar_manifiesto("crates/arch/Cargo.toml", &format!("[package]\nname = \"rsm-arch\"{e}")).is_empty());
        assert_eq!(comprobar_manifiesto("crates/jit-mem/Cargo.toml", &format!("[package]\nname = \"rsm-jit-mem\"{e}"))[0].regla, "lints");
        // El workspace prohibe `unsafe` con `forbid` (un `deny` se podria levantar con `allow`).
        let ws = |v: &str| {
            format!("[workspace]\nmembers = [\"crates/*\"]\n[workspace.package]\nedition = \"2024\"\n[workspace.lints.rust]\nunsafe_code = \"{v}\"\n")
        };
        assert!(comprobar_manifiesto("Cargo.toml", &ws("forbid")).is_empty());
        assert_eq!(comprobar_manifiesto("Cargo.toml", &ws("deny"))[0].regla, "lints");
        assert_eq!(comprobar_manifiesto("Cargo.toml", "[workspace]\nmembers = []\n")[0].regla, "lints");
        let lock = "[[package]]\nname = \"a\"\n[[package]]\nname = \"serde\"\nsource = \"registry+https://example.test\"\nchecksum = \"00\"\n";
        assert_eq!(comprobar_lock(lock).len(), 2);
    }

    #[test]
    fn lista_de_formato_solo_encoge() {
        let raiz = std::env::temp_dir();
        let sin: BTreeSet<String> = ["a.rs", "b.rs"].iter().map(|s| s.to_string()).collect();
        let pend: BTreeSet<String> = ["a.rs", "c-que-no-existe.rs"].iter().map(|s| s.to_string()).collect();
        let p = comprobar_formato(&raiz, &sin, &pend);
        assert_eq!(p.iter().map(|p| (p.gravedad, p.ruta.as_str())).collect::<Vec<_>>(), [(Gravedad::Error, "b.rs"), (Gravedad::Aviso, FORMATO_PENDIENTE)]);
    }

    #[test]
    fn repositorio_sin_datos_privados() {
        // El propio repositorio pasa las comprobaciones por archivo (sin formato ni clippy).
        let raiz = proceso::raiz();
        let lista = archivos::recorrer(&raiz);
        assert!(lista.iter().any(|e| e.rel == "crates/xtask/src/comprobar.rs"));
        assert!(!lista.iter().any(|e| e.rel.starts_with("target/") || e.rel.starts_with(".git/")));
        let vet = palabras_vetadas();
        let paq = confinamiento::paquetes(&lista);
        let errores: Vec<Problema> = archivos::en_paralelo(&lista, |e| comprobar_archivo(&e.rel, &std::fs::read(&e.ruta).unwrap_or_default(), &vet, &paq))
            .into_iter()
            .flatten()
            .filter(|p| p.gravedad == Gravedad::Error)
            .collect();
        assert!(errores.is_empty(), "{errores:#?}");
    }

    #[test]
    fn un_argumento_se_lee_solo_tras_mirar_la_longitud() {
        for mala in [
            "const a = arguments[0];",
            "op(5, message, arguments[1], arguments[2]);",
            "const o = len >= 1 ? ulong(arguments[1]) : -1;",
            "const o = arguments.length > 1 ? arguments[2] : undefined;",
            "const f = (x) => arguments[0];",
            "const v = arguments[i];",
        ] {
            let p = comprobar_archivo("crates/x/src/a.js", mala.as_bytes(), &v(), &paq());
            assert!(p.iter().any(|p| p.regla == "argumentos"), "{mala}");
        }
        for buena in [
            "const len = arguments.length, a = len ? arguments[0] : undefined;",
            "const o = len >= 2 ? ulong(arguments[1]) : -1;",
            "op(5, message, n > 1 ? arguments[1] : undefined, n > 2 ? arguments[2] : undefined, n);",
            "super(type, arguments.length > 1 ? arguments[1] : undefined);",
            "for (let i = 0; i < arguments.length; i++) push(arguments[i]);",
            "// arguments[3] no se lee.",
        ] {
            assert!(comprobar_archivo("crates/x/src/a.js", buena.as_bytes(), &v(), &paq()).is_empty(), "{buena}");
        }
    }
}
